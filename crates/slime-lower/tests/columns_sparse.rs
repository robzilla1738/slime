//! The ARM64 sparse projection may delay only nontrapping row-local work.
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir, verify_mir};

const PURE: &str = r#"
@copy
struct Sample { pos: vec2, life: f32 }

pub fn filter(mut rows: columns<Sample>, delta: f32) -> i32 {
    rows.retain_mut(|mut row| {
        row.pos = row.pos * 0.5
        row.life = row.life + delta
        row.life > 0.0
    })
    rows.len().to_i32()
}
"#;

fn arm64() -> CodegenOptions {
    CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        native_triple: "arm64-apple-darwin".into(),
        ..Default::default()
    }
}

fn lower(name: &str, source: &str) -> slime_mir::Module {
    let mut module =
        compile_to_mir(name, source).unwrap_or_else(|errors| panic!("{name}: lower: {errors:?}"));
    verify_mir(&mut module).unwrap_or_else(|errors| panic!("{name}: verify: {errors:?}"));
    module
}

#[test]
fn row_local_float_mutations_can_use_sparse_projection() {
    let w2 = include_str!("../../../bench/v03/slime/w2_columns_filter.slime");
    for (name, source) in [("w2_columns_filter", w2), ("pure", PURE)] {
        let module = lower(name, source);
        let emitted = emit_module(&module, &arm64()).expect("emit ARM64 IR");
        let ir = &emitted.llvm_ir;
        assert!(ir.contains("sparse_base"), "{name}");
        assert!(ir.contains("%mask_next = extractelement"), "{name}");
        assert!(ir.contains("%tail_keep = call"), "{name}");
        assert!(!ir.contains("%scratch = alloca [64 x i8]"), "{name}");
    }
}

#[test]
fn calls_with_effects_traps_and_owned_rows_use_the_existing_retain_paths() {
    let effect = r#"
@copy
struct Sample { pos: vec2, life: f32 }

pub fn filter(mut rows: columns<Sample>, delta: f32) -> f32 {
    let mut visits = 0.0
    rows.retain_mut(|mut row| {
        visits = visits + 1.0
        row.pos = row.pos * 0.5
        row.life = row.life + delta
        row.life > 0.0
    })
    visits
}
"#;
    let trap = PURE.replace(
        "        row.pos =",
        "        assert row.life <= 10.0\n        row.pos =",
    );
    let owned = PURE
        .replace("@copy\n", "")
        .replace("life: f32 }", "life: f32, pending: columns<i32> }");
    for (name, source, fallback) in [
        ("effect", effect, "eval_hdr:"),
        ("trap", trap.as_str(), "eval_hdr:"),
        ("owned", owned.as_str(), "cret_own_drop"),
    ] {
        let module = lower(name, source);
        let emitted = emit_module(&module, &arm64()).expect("emit ARM64 IR");
        assert!(!emitted.llvm_ir.contains("sparse_base"), "{name}");
        assert!(emitted.llvm_ir.contains(fallback), "{name}: {fallback}");
    }
}

#[test]
fn sparse_projection_requires_little_endian_native_arm64_o3() {
    let module = lower("pure", PURE);
    for (triple, target, opt_level, sparse) in [
        ("arm64-apple-darwin", Target::Native, OptLevel::O3, true),
        (
            "aarch64-unknown-linux-gnu",
            Target::Native,
            OptLevel::O3,
            true,
        ),
        (
            "aarch64_be-unknown-linux-gnu",
            Target::Native,
            OptLevel::O3,
            false,
        ),
        ("arm64-apple-darwin", Target::Native, OptLevel::O0, false),
        ("arm64-apple-darwin", Target::Native, OptLevel::Oz, false),
        ("arm64-apple-darwin", Target::Wasm32, OptLevel::O3, false),
        (
            "x86_64-unknown-linux-gnu",
            Target::Native,
            OptLevel::O3,
            false,
        ),
    ] {
        let options = CodegenOptions {
            target,
            opt_level,
            native_triple: triple.into(),
            ..arm64()
        };
        let emitted = emit_module(&module, &options).expect("emit cross-target IR");
        assert_eq!(
            emitted.llvm_ir.contains("sparse_base"),
            sparse,
            "{triple} {target:?} {opt_level:?}"
        );
    }
}

#[test]
fn trap_site_instrumentation_disables_sparse_projection() {
    let module = lower("pure", PURE);
    let options = CodegenOptions {
        trap_mode: TrapMode::TrapSite,
        ..arm64()
    };
    let emitted = emit_module(&module, &options).expect("emit trap-site IR");
    assert!(!emitted.llvm_ir.contains("sparse_base"));
    assert!(emitted.llvm_ir.contains("eval_hdr:"));
}

#[test]
fn strict_difference_order_requires_zero_and_a_uniform_operand() {
    let source = PURE.replace("row.life + delta", "row.life - delta");
    for (comparison, eligible) in [
        ("row.life > 0.0", true),
        ("row.life < 0.0", true),
        ("0.0 < row.life", true),
        ("0.0 > row.life", true),
        ("row.life >= 0.0", false),
        ("row.life <= 0.0", false),
        ("row.life == 0.0", false),
        ("row.life != 0.0", false),
        ("row.life > 1.0", false),
    ] {
        let src = source.replace("row.life > 0.0", comparison);
        let module = lower("strict", &src);
        let emitted = emit_module(&module, &arm64()).expect("emit strict projection");
        let ir = emitted.llvm_ir;
        assert!(ir.contains("fsub <16 x float>"), "{comparison}");
        assert_eq!(ir.contains("%order_direct"), eligible, "{comparison}");
    }
    let varying = source
        .replace("life: f32", "life: f32, cost: f32")
        .replace("row.life - delta", "row.life - row.cost");
    let module = lower("varying", &varying);
    let ir = emit_module(&module, &arm64())
        .expect("emit varying")
        .llvm_ir;
    assert!(ir.contains("fsub <16 x float>"));
    assert!(!ir.contains("%order_direct"));
}

#[cfg(target_arch = "aarch64")]
#[test]
fn strict_column_order_preserves_subnormals_and_survivor_bits() {
    use slime_llvm::compile_native;
    use std::process::Command;

    let mut source = String::from("@copy\nstruct Reading { value: f32 }\n");
    let mut harness = String::from(
        r#"
#include <stdint.h>
#include <string.h>
static float as_float(uint32_t bits) {
    float out;
    memcpy(&out, &bits, sizeof out);
    return out;
}
static uint32_t as_bits(float value) {
    uint32_t out;
    memcpy(&out, &value, sizeof out);
    return out;
}
"#,
    );
    let mut checks = String::new();
    // Adjacent normals around 2^-126 subtract to a subnormal. At 2^-102
    // even the predecessor is a full minimum normal away.
    for (id, (threshold, comparison, op)) in [
        (0x00800000u32, "row.value > 0.0", ">"),
        (0x00800001, "0.0 > row.value", "<"),
        (0x0c800000, "row.value < 0.0", "<"),
        (0x3e800000, "0.0 < row.value", ">"),
        (0xff800000, "row.value > 0.0", ">"),
        (0x7f800000, "row.value < 0.0", "<"),
        (0x7fc00001, "0.0 < row.value", ">"),
    ]
    .into_iter()
    .enumerate()
    {
        source.push_str(&format!(
            r#"
pub fn filter_{id}(bits: u32) -> u32 {{
    let mut rows = columns.<Reading>.with_capacity(64u32)
    let limit = f32.from_bits({threshold}u32)
    for i in 0u32..64u32 {{
        let value = if i == 61u32 {{ f32.from_bits(bits) }} else {{ limit }}
        let _ = rows.try_push(Reading {{ value: value }})
    }}
    rows.retain_mut(|mut row| {{
        row.value = row.value - limit
        {comparison}
    }})
    if rows.len() > 1usize {{ return 0u32 }}
    for row in rows {{ return row.value.to_bits() }}
    4294967295u32
}}
"#
        ));
        harness.push_str(&format!("extern uint32_t filter_{id}(uint32_t);\n"));
        checks.push_str(&format!(
            r#"
    volatile float limit{id} = as_float({threshold}u);
    float delta{id} = as_float(bits) - limit{id};
    uint32_t expected{id} = delta{id} {op} 0.0f ? as_bits(delta{id}) : UINT32_MAX;
    if (filter_{id}(bits) != expected{id}) return {id} + 1;
"#
        ));
    }
    harness.push_str(&format!(
        r#"
int main(void) {{
    uint64_t saved;
    __asm__ volatile("mrs %0, fpcr" : "=r"(saved));
    const uint32_t inputs[] = {{0,0x80000000,1,0x80000001,0x007fffff,0x00800000,0x00800001,
        0x0c7fffff,0x0c800000,0x0c800001,0x3e7fffff,0x3e800000,0x3e800001,
        0x7f800000,0xff800000,0x7fc00001}};
    for (uint64_t flush = 0; flush <= 1; ++flush) {{
        uint64_t mode = (saved & ~(1ull << 24)) | (flush << 24);
        __asm__ volatile("msr fpcr, %0" :: "r"(mode) : "memory");
        for (unsigned i = 0; i < sizeof inputs / sizeof *inputs; ++i) {{
            uint32_t bits = inputs[i];
            {checks}
        }}
    }}
    __asm__ volatile("msr fpcr, %0" :: "r"(saved) : "memory");
    return 0;
}}
"#
    ));
    let module = lower("order", &source);
    let opts = CodegenOptions {
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&module, &opts).expect("emit native").llvm_ir;
    assert_eq!(ir.matches("%order_direct =").count(), 7);
    let exe = std::env::temp_dir().join(format!("slime-order-{}", std::process::id()));
    compile_native(&ir, &exe, &opts, Some(&harness)).expect("compile native");
    let status = Command::new(&exe).status().expect("run float cases");
    assert!(status.success(), "{status}");
}
