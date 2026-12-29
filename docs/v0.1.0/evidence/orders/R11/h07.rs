//! Add actual float display to each full H07 program. The stock generator
//! checks floating-point operations but prints their integer checksums.
use slime_fuzz::generate::positive_sections;
use slime_fuzz::model::{render_program, Section, SectionKind};
use slime_fuzz::rng::Rng;
use slime_fuzz::runner::{run_campaign, RunnerConfig};

fn main() -> Result<(), String> {
    let config = RunnerConfig::full("target/release/slime".into(), "target/r11-generated".into());
    let mut programs = Vec::new();
    for seed in 20261229..20261245 {
        let mut sections = positive_sections(seed);
        let mut rng = Rng::new(seed);
        let a = rng.range_i32(-1_000_000, 1_000_000) as f32 / 1000.0;
        let b = rng.range_i64(-100_000_000, 100_000_000) as f64 / 1000.0;
        let items = format!(
            r#"@no_alloc
fn display_probe() -> i64 {{
    let a = f32.from_bits(0x{:08x}u32)
    let b = f64.from_bits(0x{:016x}u64)
    let mut buf = [0u8; 96]
    let Ok(text) = fmt_into(mut buf, "{{a:09.2}}|{{b}}|{{a}}|{{b:.2}}") else {{ return -1i64 }}
    if text == "{a:09.2}|{b}|{a}|{b:.2}" {{ 1i64 }} else {{ 0i64 }}
}}

test "generated float layout and shortest display" {{
    assert display_probe() == 1i64
}}
"#,
            a.to_bits(),
            b.to_bits(),
        );
        sections.push(Section {
            name: "display".into(),
            features: vec!["text.fmt_into_noalloc"],
            items,
            kind: SectionKind::Value {
                function: "display_probe".into(),
                value: 1,
            },
        });
        programs.push(render_program(seed, seed, sections)?);
    }
    let summary = run_campaign(&config, &programs);
    println!("{} programs, {:?}", summary.total, summary.per_engine);
    for engine in &config.engines {
        if summary.per_engine.get(engine.as_str()) != Some(&(programs.len(), 0)) {
            return Err(format!(
                "missing or failed {engine:?} results: {:?}",
                summary.failures
            ));
        }
    }
    Ok(())
}
