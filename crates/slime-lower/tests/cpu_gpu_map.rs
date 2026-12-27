//! The same element function must work from Slime CPU code and on device.
use slime_gpu::{compile_gpu_module, CompiledGpuBundle};
use slime_lower::{compile_to_gpu, compile_to_mir};
use slime_vm::{Value, Vm};

const SOURCE: &str = include_str!("../../../examples/07_cpu_gpu.slime");

fn compile(source: &str) -> CompiledGpuBundle {
    let gpu = compile_to_gpu("particle", source).expect("lower compute kernel");
    compile_gpu_module(&gpu, &Default::default(), &Default::default()).expect("emit compute kernel")
}

#[test]
fn particle_kernel_and_layout() {
    let bundle = compile(SOURCE);
    assert!(bundle.shaders.wgsl.contains("@compute"));
    assert!(bundle.shaders.msl.contains("kernel void"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(!bundle.shaders.hlsl.is_empty());
    let buffers = &bundle.manifest.storage_columns;
    assert_eq!(buffers.len(), 2);
    assert_eq!(buffers[0].binding, 0);
    assert_eq!(buffers[1].binding, 2);
    assert!(!buffers[0].read_write && buffers[1].read_write);
    assert!(buffers.iter().all(|x| x.elem_stride == 16 && x.referenced));
    let uniforms = &bundle.manifest.uniforms;
    assert_eq!(uniforms.len(), 2);
    assert_eq!(uniforms[0].binding, 1);
    assert_eq!(uniforms[1].binding, 3);
    assert_eq!(uniforms[1].name, "advance_count");
    let map = bundle.manifest.entry_points[0]
        .pointwise
        .as_ref()
        .expect("map ABI");
    assert_eq!(map.width, 64);
    assert_eq!(
        map.inputs,
        [buffers[0].name.as_str(), uniforms[0].name.as_str()]
    );
    assert_eq!(map.output, buffers[1].name);
    assert_eq!(map.count, uniforms[1].name);

    let mir = compile_to_mir("particle", SOURCE).expect("lower CPU particle");
    let mut vm = Vm::new(&mir);
    let mut expected = Vec::new();
    for i in 0..67 {
        let x = i as f32;
        let p = Value::Struct {
            id: slime_mir::StructId(0),
            fields: vec![Value::Vec2([x, 1.0]), Value::Vec2([2.0, -x])],
        };
        let step = vm
            .call_by_name("advance", vec![p, Value::F32(0.25)])
            .expect("CPU step");
        let Value::Struct { fields, .. } = step else {
            panic!("expected particle")
        };
        let [Value::Vec2(pos), Value::Vec2(vel)] = fields.as_slice() else {
            panic!("expected position and velocity")
        };
        assert_eq!(*pos, [x + 0.5, 0.5 - 0.25 * x]);
        assert_eq!(*vel, [2.0, -2.0 - x]);
        expected.extend(pos.iter().chain(vel).flat_map(|f| f.to_ne_bytes()));
    }
    // The final partial workgroup must leave all trailing sentinel bytes intact.
    expected.resize(128 * 16, 0xa5);
    #[cfg(target_os = "macos")]
    assert_eq!(metal_readback(&bundle), expected);
}

#[test]
fn rounding_keeps_ties_and_signed_zero() {
    let bundle = compile(
        r#"
@cpu_gpu
fn quantize(p: vec4, @uniform dt: f32) -> vec4 {
    let tie = dt + dt
    round(vec4(p.x + tie, p.w - tie, -dt, round(p.x - tie)))
}
"#,
    );
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.msl.contains("kernel void"));
    assert!(!bundle.shaders.hlsl.is_empty());
    assert!(bundle.shaders.wgsl.contains("bitcast"));
    #[cfg(target_os = "macos")]
    {
        let mut expected = Vec::new();
        for i in 0..67 {
            let n = i as f32;
            let last = if i == 0 { -1.0 } else { n };
            for value in [n + 1.0, -n - 1.0, -0.0, last] {
                expected.extend(value.to_ne_bytes());
            }
        }
        expected.resize(128 * 16, 0xa5);
        assert_eq!(metal_readback(&bundle), expected);
    }
}

#[cfg(target_os = "macos")]
fn metal_readback(bundle: &CompiledGpuBundle) -> Vec<u8> {
    read_entry(bundle, 0)
}

#[cfg(target_os = "macos")]
fn read_entry(bundle: &CompiledGpuBundle, index: usize) -> Vec<u8> {
    let particles: Vec<_> = (0..128)
        .flat_map(model::input)
        .flat_map(f32::to_ne_bytes)
        .collect();
    dispatch(
        bundle,
        index,
        &particles,
        &0.25f32.to_ne_bytes(),
        model::COUNT,
        16,
    )
}

#[cfg(target_os = "macos")]
fn dispatch(
    bundle: &CompiledGpuBundle,
    index: usize,
    a: &[u8],
    b: &[u8],
    count: usize,
    stride: usize,
) -> Vec<u8> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let entry = &bundle.manifest.entry_points[index].msl_name;
    static RUNNER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let runner = RUNNER.get_or_init(|| {
        let runner =
            std::env::temp_dir().join(format!("slime-particle-map-{}", std::process::id()));
        let build = Command::new("clang")
            .args([
                "-fobjc-arc",
                "-O2",
                "-framework",
                "Metal",
                "-framework",
                "Foundation",
                "tests/cpu_gpu_map.m",
                "-o",
            ])
            .arg(&runner)
            .status()
            .expect("compile Metal runner");
        assert!(build.success());
        runner
    });
    let slots = (0..4).map(|i| {
        let binding = 4 * index as u32 + i;
        bundle
            .manifest
            .metal_bindings
            .iter()
            .find(|b| &b.entry == entry && b.group == 0 && b.binding == binding)
            .expect("Metal slot")
            .slot
            .to_string()
    });
    let mut child = Command::new(runner)
        .arg(entry)
        .args(slots)
        .args([a.len(), b.len(), count, stride].map(|v| v.to_string()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("launch Metal runner");
    let mut stdin = child.stdin.take().expect("pipe");
    for bytes in [a, b, bundle.shaders.msl.as_bytes()] {
        stdin.write_all(bytes).expect("submit buffer or shader");
    }
    drop(stdin);
    let result = child.wait_with_output().expect("wait for Metal");
    assert!(
        result.status.success(),
        "Metal runner failed: {}",
        result.status
    );
    result.stdout
}

#[test]
fn multiple_pointwise_entries_share_helpers_and_avoid_explicit_bindings() {
    let src = r#"
@cpu_gpu @workgroup_size(32)
fn half_value(x: f32) -> f32 { x * 0.5f32 }
@cpu_gpu
fn add_half(x: f32, y: f32) -> f32 { half_value(x) + y }
@gpu(compute) @workgroup_size(1)
fn existing(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) @binding(0,0) buf: gpu_buf<f32>) { buf[gid.x] = half_value(buf[gid.x]) }
"#;
    let bundle = compile(src);
    assert_eq!(bundle.manifest.entry_points.len(), 3);
    let entries = &bundle.manifest.entry_points;
    assert!(entries[0].pointwise.is_none());
    assert_eq!(
        entries[1].pointwise.as_ref().expect("custom width").width,
        32
    );
    assert_eq!(
        entries[2].pointwise.as_ref().expect("two inputs").inputs,
        ["add_half_input_x", "add_half_input_y"]
    );
    assert!(bundle.shaders.wgsl.contains("@workgroup_size(32, 1, 1)"));
    assert_eq!(
        bundle
            .shaders
            .wgsl
            .matches("fn half_value_element(")
            .count(),
        1
    );
    assert!(bundle
        .manifest
        .storage_columns
        .iter()
        .any(|b| b.name == "buf" && b.binding == 0));
}

#[test]
fn reject_invalid_map_signatures() {
    for src in [
        "@cpu_gpu @workgroup_size(32, 2) fn bad(x: f32) -> f32 { x }",
        "@cpu_gpu fn bad(mut x: f32) -> f32 { x }",
        "@cpu_gpu fn bad(x: bool) -> bool { !x }",
    ] {
        let errors = compile_to_gpu("bad", src).expect_err("invalid map");
        assert!(
            errors.iter().any(|d| d.message.contains("pointwise")),
            "{errors:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[path = "models/lanes.rs"]
mod model;

#[cfg(target_os = "macos")]
#[test]
fn metal_pointwise_math() {
    let bundle = compile(model::SOURCE);
    assert_eq!(bundle.manifest.entry_points.len(), 5);
    let mut adjacent_lanes = Vec::new();
    for (index, entry) in bundle.manifest.entry_points.iter().enumerate() {
        let name = &entry.source_name;
        let data = read_entry(&bundle, index);
        assert_eq!(data.len(), 128 * 16);
        assert!(data[model::COUNT * 16..].iter().all(|&b| b == 0xa5));
        for i in 0..model::COUNT {
            let want = model::expected(name, model::input(i));
            let actual: [f32; 4] = std::array::from_fn(|lane| {
                let offset = 16 * i + lane * 4;
                f32::from_ne_bytes(data[offset..offset + 4].try_into().expect("f32"))
            });
            for (lane, (&got, expected)) in actual.iter().zip(want).enumerate() {
                if name == "ratio" && got != expected {
                    let denominator = 4.0 * model::input(i)[lane].abs() + 1.0;
                    assert!(
                        brackets_reciprocal(got, denominator),
                        "Metal ratio {i}/{lane}: {got}"
                    );
                    adjacent_lanes.push(4 * i + lane);
                } else {
                    assert_eq!(got, expected, "Metal {name} row {i} lane {lane}");
                }
            }
        }
    }
    eprintln!(
        "Metal 1340 values, {} divisions adjacent to nearest at lanes {adjacent_lanes:?}",
        adjacent_lanes.len()
    );
    assert!(
        adjacent_lanes.len() <= 14,
        "division precision regression at lanes {adjacent_lanes:?}"
    );
}

// For these small integer denominators the product is exact in f64. Require the
// exact quotient or one of the two floats immediately surrounding it. A strict
// crossing rules out either neighbor when the quotient itself is representable.
#[cfg(target_os = "macos")]
fn brackets_reciprocal(value: f32, denominator: f32) -> bool {
    if !value.is_finite() || value <= 0.0 {
        return false;
    }
    let residual = |v: f32| f64::from(v) * f64::from(denominator) - 1.0;
    let error = residual(value);
    let next = if error < 0.0 {
        value.to_bits() + 1
    } else {
        value.to_bits() - 1
    };
    error == 0.0 || error * residual(f32::from_bits(next)) < 0.0
}

#[cfg(target_os = "macos")]
#[test]
fn division_bound_rejects_second_neighbor_and_inexact_powers() {
    let exact = 0.25_f32.to_bits();
    let above = (1.0_f32 / 33.0).to_bits();
    for delta in [-1, 1] {
        assert!(!brackets_reciprocal(
            f32::from_bits(exact.wrapping_add_signed(delta)),
            4.0
        ));
    }
    assert!(brackets_reciprocal(f32::from_bits(above - 1), 33.0));
    assert!(!brackets_reciprocal(f32::from_bits(above - 2), 33.0));
    assert!(!brackets_reciprocal(f32::from_bits(above + 1), 33.0));
}

#[test]
fn emitted_metal_carries_safe_arithmetic_without_host_flags() {
    let bundle = compile(include_str!("../../../bench/v06/conformance/quotients.slime"));
    assert!(bundle.shaders.msl.starts_with("#pragma METAL fp math_mode(safe)\n"));
    assert!(!bundle.shaders.wgsl.contains("#pragma"));
}

#[cfg(target_os = "macos")]
#[test]
fn metal_division_preserves_exact_powers_and_normal_quotients() {
    let bundle = compile(include_str!("../../../bench/v06/conformance/quotients.slime"));
    let index = bundle.manifest.entry_points.iter()
        .position(|entry| entry.source_name == "ordinary").expect("ordinary division");
    // Each pair multiplies the reciprocal estimate by a nontrivial numerator.
    // Include exact powers as well as ratios close to a rounding boundary.
    let mut seed = 0x2606u32;
    let mut sample = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        f32::from_bits((seed & 0x87ff_ffff) | 0x3800_0000)
    };
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut expected = Vec::new();
    for i in 0..(1025 * 4) {
        let x = sample();
        let y = if i < 254 { f32::from_bits(((i % 127) + 64) << 23) } else { sample() };
        a.extend(x.to_ne_bytes());
        b.extend(y.to_ne_bytes());
        expected.extend((x / y).to_ne_bytes());
    }
    expected.resize(1088 * 16, 0xa5);
    let actual = dispatch(&bundle, index, &a, &b, 1025, 16);
    assert_eq!(actual.len(), expected.len());
    for (lane, (got, want)) in actual.chunks_exact(4).zip(expected.chunks_exact(4)).enumerate() {
        assert_eq!(got, want, "Metal ordinary division lane {lane}");
    }
}

#[test]
fn nearest_division_is_opt_in_and_shared() {
    let bundle = compile(include_str!(
        "../../../bench/v06/conformance/division.slime"
    ));
    assert_eq!(bundle.shaders.wgsl.matches("fn slime_div_rn(").count(), 1);
    assert!(!compile(SOURCE).shaders.wgsl.contains("slime_div_rn"));
    assert!(!bundle.shaders.spirv_words.is_empty());
    assert!(bundle.shaders.hlsl.contains("slime_div_rn"));
    assert!(bundle.shaders.msl.contains("slime_div_rn"));
    #[cfg(target_os = "macos")]
    {
        let mut expected = Vec::new();
        for i in 0..model::COUNT {
            for value in model::expected("ratio", model::input(i)) {
                expected.extend(value.to_ne_bytes());
            }
        }
        expected.resize(128 * 16, 0xa5);
        assert_eq!(metal_readback(&bundle), expected);
        eprintln!("Metal precise_ratio 268 exact values and 61 untouched tail records");
        metal_division_sweep(&bundle);
    }
}

#[cfg(target_os = "macos")]
fn metal_division_sweep(bundle: &CompiledGpuBundle) {
    // Different significands from the browser sweep. Compare raw bits against Rust.
    let mut seed = 0xa93c_17f1u32;
    let mut sample = |exponent: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        f32::from_bits((exponent << 23) | (seed & 0x807f_ffff))
    };
    let mut pairs = Vec::new();
    for x in 0..255 {
        for y in 0..255 {
            pairs.push((sample(x), sample(y)));
        }
    }
    let edge = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        2.0,
        -2.0,
        f32::from_bits(1),
        f32::from_bits(3),
        f32::from_bits(5),
        f32::from_bits(0x007f_ffff),
        f32::MIN_POSITIVE,
        f32::MAX,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    for x in edge {
        for y in edge {
            pairs.push((x, y));
        }
    }
    let a: Vec<_> = pairs.iter().flat_map(|(x, _)| x.to_ne_bytes()).collect();
    let b: Vec<_> = pairs.iter().flat_map(|(_, y)| y.to_ne_bytes()).collect();
    let index = bundle
        .manifest
        .entry_points
        .iter()
        .position(|entry| entry.source_name == "quotient")
        .expect("scalar division");
    let data = dispatch(bundle, index, &a, &b, pairs.len(), 4);
    assert_eq!(data.len(), pairs.len().div_ceil(64) * 64 * 4);
    assert!(data[4 * pairs.len()..].iter().all(|&b| b == 0xa5));
    for (&(x, y), bytes) in pairs.iter().zip(data.chunks_exact(4)) {
        let got = f32::from_ne_bytes(bytes.try_into().expect("four-byte Metal lane"));
        let want = x / y;
        assert!(
            got.to_bits() == want.to_bits() || (want.is_nan() && got.is_nan()),
            "Metal {x:?} / {y:?}: expected {want:?}, got {got:?}"
        );
    }
    eprintln!("Metal nearest division {} pairs passed", pairs.len());
}

#[test]
fn normalize_obeys_the_mir_zero_length_rule() {
    use slime_vm::gpu_oracle::{run_compute, OracleValue as G};
    use std::collections::BTreeMap;

    for (swizzle, result) in [
        ("xy", "vec4(n.x, n.y, 0.0, 0.0)"),
        ("xyz", "vec4(n.x, n.y, n.z, 0.0)"),
        ("xyzw", "n"),
    ] {
        let source = format!(
            "@cpu_gpu
fn direction(p: vec4, @uniform gain: f32) -> vec4 {{
    let n = normalize(p.{swizzle} * gain)
    {result}
}}"
        );
        let gpu = compile_to_gpu("direction", &source).expect("lower shader");
        let bundle = compile_gpu_module(&gpu, &Default::default(), &Default::default())
            .expect("emit shader");
        assert!(!bundle.shaders.spirv_words.is_empty());
        assert!(!bundle.shaders.hlsl.is_empty());
        let tiny = 2.0f32.powi(-80);
        let mut rows = vec![
            ([0.0f32; 4], [0.0f32; 4]),
            ([-0.0; 4], [0.0; 4]),
            ([-tiny, tiny, 0.0, 0.0], [0.0; 4]),
        ];
        // Half-minimum squares round to zero, while either side of a
        // rounded half step must use the exact product to choose a side.
        let small = 2.0f32.powi(-74);
        for (a, b, length) in [
            (0.866_025_4, 0.75, 1.0),
            (1.118_034, 1.625, 2.0),
            (1.118_034, 1.5, 3.5f32.sqrt()),
        ] {
            rows.push((
                [a * small, b * small, 0.0, 0.0],
                [a / length, b / length, 0.0, 0.0],
            ));
        }
        for exp in [-66, -65, 0] {
            let scale = 2.0f32.powi(exp);
            rows.push(([-3.0 * scale, 4.0 * scale, 0.0, 0.0], [-0.6, 0.8, 0.0, 0.0]));
        }
        for lane in 0..swizzle.len() {
            for sign in [-1.0, 1.0] {
                for power in [-75, -74, -64, -60, 0, 60] {
                    let mut p = [0.0; 4];
                    let mut unit = [0.0; 4];
                    p[lane] = sign * 2.0f32.powi(power);
                    if power != -75 {
                        unit[lane] = sign;
                    }
                    rows.push((p, unit));
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            let data: Vec<_> = rows
                .iter()
                .flat_map(|(p, _)| p.iter().flat_map(|x| x.to_ne_bytes()))
                .collect();
            let bytes = dispatch(&bundle, 0, &data, &1.0f32.to_ne_bytes(), rows.len(), 16);
            for (i, (_, want)) in rows.iter().enumerate() {
                assert_eq!(
                    &bytes[i * 16..][..16],
                    &want.map(f32::to_ne_bytes).concat(),
                    "Metal {swizzle} row {i}"
                );
            }
            assert_eq!(
                &bytes[rows.len() * 16..],
                vec![0xa5; (64 - rows.len()) * 16]
            );
        }

        // 12 / 13 and 12 * (1 / 13) differ by one binary32 step.
        rows.push(([12.0, 5.0, 0.0, 0.0], [12.0 / 13.0, 5.0 / 13.0, 0.0, 0.0]));
        let mir = compile_to_mir("direction", &source).expect("lower CPU");
        let mut vm = Vm::new(&mir);
        let mut globals = BTreeMap::from([
            (
                0,
                G::Array(rows.iter().map(|(p, _)| G::vec_f32(p)).collect()),
            ),
            (1, G::F32(1.0)),
            (2, G::Array(vec![G::Unit; 64])),
            (3, G::U32(rows.len() as u32)),
        ]);
        run_compute(&gpu, "direction", [1, 1, 1], &mut globals).expect("simulate");
        let G::Array(out) = &globals[&2] else {
            panic!("output array")
        };
        for (i, (p, want)) in rows.iter().enumerate() {
            let Value::Vec4(cpu) = vm
                .call_by_name("direction", vec![Value::Vec4(*p), Value::F32(1.0)])
                .expect("CPU")
            else {
                panic!("vec4")
            };
            assert_eq!(
                cpu.map(f32::to_bits),
                want.map(f32::to_bits),
                "CPU {swizzle} row {i}"
            );
            assert_eq!(out[i], G::vec_f32(want), "simulator {swizzle} row {i}");
        }
        assert!(out[rows.len()..].iter().all(|v| *v == G::Unit));
    }
}

#[test]
fn structured_uniform_layout_matches_cpu_and_metal() {
    let source = include_str!("../../../bench/v06/conformance/uniform-layout.slime");
    let bundle = compile(source);

    let params_layout = bundle.buffer_layout(0, 1).expect("params canonical layout");
    assert_eq!(params_layout.byte_size, 80);
    assert_eq!(params_layout.align, 16);
    assert_eq!(params_layout.packed_size, 28);
    assert!(params_layout.needs_repack());
    assert_eq!(
        params_layout.live_ranges,
        [0..4, 16..20, 32..36, 48..52, 64..76]
    );
    let mut packed_params = Vec::new();
    let values = [1.5f32, -2.25, 3.0, 0.75];
    let axis = [10.0f32, -20.0, 30.0];
    for v in values.into_iter().chain(axis) {
        packed_params.extend(v.to_ne_bytes());
    }
    let gpu_params = params_layout.pack(&packed_params).expect("pack params");
    assert_eq!(gpu_params.len(), 80);
    assert_eq!(params_layout.unpack(&gpu_params).expect("unpack params"), packed_params);

    // Poison every std140 padding byte to confirm shaders never read padding.
    let mut poisoned_params = gpu_params.clone();
    for (i, byte) in poisoned_params.iter_mut().enumerate() {
        let live = params_layout.live_ranges.iter().any(|r| r.contains(&(i as u32)));
        if !live {
            *byte = 0xff;
        }
    }

    let nested_layout = bundle.buffer_layout(0, 5).expect("nested canonical layout");
    assert_eq!(nested_layout.byte_size, 240);
    assert_eq!(nested_layout.align, 16);
    let weights = [[2.0f32, -1.0], [-0.5, 4.0]];
    let dirs = [[1.0f32, 2.0, 3.0], [-2.0, 0.5, 1.5]];
    let xform = [2.0f32, -1.0, 0.5, 3.0];
    let basis = [1.0f32, 0.0, 2.0, 0.0, -1.0, 0.5, 0.25, 1.0, 1.0];
    let gain = 2.0f32;
    let mut packed_nested = packed_params.clone();
    for w in weights {
        for x in w {
            packed_nested.extend(x.to_ne_bytes());
        }
    }
    for d in dirs {
        for x in d {
            packed_nested.extend(x.to_ne_bytes());
        }
    }
    for x in xform.into_iter().chain(basis).chain([gain]) {
        packed_nested.extend(x.to_ne_bytes());
    }
    let mut gpu_nested = nested_layout.pack(&packed_nested).expect("pack nested");
    assert_eq!(nested_layout.unpack(&gpu_nested).expect("unpack nested"), packed_nested);
    for (i, byte) in gpu_nested.iter_mut().enumerate() {
        let live = nested_layout.live_ranges.iter().any(|r| r.contains(&(i as u32)));
        if !live {
            *byte = 0xff;
        }
    }

    let mir = compile_to_mir("uniform_layout", source).expect("lower CPU uniform_layout");
    let mut vm = Vm::new(&mir);
    let params_val = Value::Struct {
        id: slime_mir::StructId(1),
        fields: vec![
            Value::Array(values.into_iter().map(Value::F32).collect()),
            Value::Vec3(axis),
        ],
    };
    let tail_val = Value::Struct {
        id: slime_mir::StructId(0),
        fields: vec![Value::F32(gain)],
    };
    let nested_val = Value::Struct {
        id: slime_mir::StructId(2),
        fields: vec![
            params_val.clone(),
            Value::Array(weights.into_iter().map(Value::Vec2).collect()),
            Value::Array(dirs.into_iter().map(Value::Vec3).collect()),
            Value::Tuple(vec![
                Value::Vec2([xform[0], xform[1]]),
                Value::Vec2([xform[2], xform[3]]),
            ]),
            Value::Tuple(vec![
                Value::Vec3([basis[0], basis[1], basis[2]]),
                Value::Vec3([basis[3], basis[4], basis[5]]),
                Value::Vec3([basis[6], basis[7], basis[8]]),
            ]),
            tail_val,
        ],
    };

    for count in [1usize, 16, 17, 63, 64, 65] {
        let mut input = Vec::with_capacity(count * 16);
        let mut exp_params = Vec::with_capacity(count.div_ceil(64) * 64 * 16);
        let mut exp_nested = Vec::with_capacity(count.div_ceil(64) * 64 * 16);
        for i in 0..count {
            let p = [
                i as f32 * 0.25 - 3.0,
                i as f32 * 0.5 - 1.0,
                (i % 7) as f32 - 3.0,
                i as f32 * 0.125,
            ];
            input.extend(p.into_iter().flat_map(f32::to_ne_bytes));
            let Value::Vec4(wp) = vm
                .call_by_name("apply_params", vec![Value::Vec4(p), params_val.clone()])
                .expect("CPU apply_params")
            else {
                panic!("expected vec4");
            };
            let Value::Vec4(wn) = vm
                .call_by_name("apply_nested", vec![Value::Vec4(p), nested_val.clone()])
                .expect("CPU apply_nested")
            else {
                panic!("expected vec4");
            };
            exp_params.extend(wp.into_iter().flat_map(f32::to_ne_bytes));
            exp_nested.extend(wn.into_iter().flat_map(f32::to_ne_bytes));
        }
        let padded = count.div_ceil(64) * 64 * 16;
        exp_params.resize(padded, 0xa5);
        exp_nested.resize(padded, 0xa5);
        #[cfg(target_os = "macos")]
        {
            let got_params = dispatch(&bundle, 0, &input, &poisoned_params, count, 16);
            assert_eq!(got_params, exp_params, "Metal apply_params count={count}");
            let got_nested = dispatch(&bundle, 1, &input, &gpu_nested, count, 16);
            assert_eq!(got_nested, exp_nested, "Metal apply_nested count={count}");
        }
    }
}
