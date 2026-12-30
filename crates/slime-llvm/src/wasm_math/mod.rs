//! Link only the required freestanding math functions. No host imports or sysroot.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

const CR_FLAGS: &[&str] = &[
    "-ffreestanding",
    "-fno-stack-protector",
    "-ffp-contract=off",
    "-fno-builtin",
    "-fvisibility=hidden",
];

/// Stage only the correctly-rounded freestanding C math sources needed by `ir`.
/// Returns empty lists when no `__slime_cr_*` call is present (0 B overhead).
pub fn prepare_cr(dir: &Path, ir: &str) -> io::Result<(Vec<PathBuf>, Vec<String>)> {
    let need_f32 = ir.contains("float @__slime_cr_");
    let need_f64 = ir.contains("double @__slime_cr_");
    let need_half = ir.contains("__slime_cr_f16_") || ir.contains("__slime_cr_bf16_")
        || ir.contains("__slime_cr_f32_to_f16") || ir.contains("__slime_cr_f64_to_f16")
        || ir.contains("__slime_cr_f32_to_bf16") || ir.contains("__slime_cr_f64_to_bf16");
    let need_fmod = ir.contains("__slime_cr_fmod") || need_half;
    let need_cr_f32 = ir.lines().any(|l| l.contains("float @__slime_cr_") && !l.contains("@__slime_cr_fmodf(") && !l.contains("_f16_") && !l.contains("_bf16_"));
    let need_cr_f64 = ir.lines().any(|l| l.contains("double @__slime_cr_") && !l.contains("@__slime_cr_fmod(") && !l.contains("_f16_") && !l.contains("_bf16_"));
    if !need_f32 && !need_f64 && !need_half {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut sources = Vec::new();
    macro_rules! stage_cr {
        ($($name:literal),+) => {
            $(fs::write(dir.join($name), include_bytes!(concat!("cr/", $name)))?;
              if $name.ends_with(".c") { sources.push(dir.join($name)); })+
        }
    }
    stage_cr!("slime_math.h");
    if need_fmod {
        stage_cr!("slime_math_fmod.c");
    }
    if need_half {
        stage_cr!("slime_math_half.c");
    }
    if need_cr_f32 || need_cr_f64 {
        stage_cr!("slime_math_bf.h", "slime_math_tables.h", "slime_math_bf.c");
    }
    if need_cr_f32 {
        stage_cr!("slime_math_f32.c");
    }
    if need_cr_f64 {
        stage_cr!("slime_math_fma.c", "slime_math_f64.c");
    }
    Ok((sources, CR_FLAGS.iter().map(|s| (*s).to_owned()).collect()))
}

pub fn prepare(dir: &Path, ir: &str) -> io::Result<(Vec<PathBuf>, Vec<String>)> {
    let need_round_f32 = ir.contains("float @__slime_roundf(");
    let need_round_f64 = ir.contains("double @__slime_round(");
    if !need_round_f32 && !need_round_f64 {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut sources = Vec::new();
    let flags = vec![
        "-ffreestanding".to_owned(),
        "-ffp-contract=off".to_owned(),
        "-fvisibility=hidden".to_owned(),
        "-Dround=__slime_round".to_owned(),
        "-Droundf=__slime_roundf".to_owned(),
    ];
    macro_rules! stage {
        ($($name:literal),+) => {
            $(fs::write(dir.join($name), include_bytes!($name))?;
              if $name.ends_with(".c") { sources.push(dir.join($name)); })+
        }
    }
    stage!("math.h", "features.h", "libm.h");
    if need_round_f32 {
        stage!("roundf.c");
    }
    if need_round_f64 {
        stage!("round.c");
    }
    Ok((sources, flags))
}

// Retain the applicable MIT notice when musl `round`/`roundf` is linked into wasm32.
pub fn add_notice(path: &Path, _ir: &str) -> io::Result<()> {
    let license = include_str!("COPYRIGHT")
        .split("Authors/contributors")
        .next()
        .expect("splitting the license yields at least one section");
    let text = format!("Copyright (c) 2017-2018, Arm Limited.\n{license}");
    let name = b"slime.musl.license";
    let mut file = fs::OpenOptions::new().append(true).open(path)?;
    let mut size = text.len() + name.len() + 1;
    file.write_all(&[0])?;
    while size >= 128 {
        file.write_all(&[size as u8 | 128])?;
        size >>= 7;
    }
    file.write_all(&[size as u8, name.len() as u8])?;
    file.write_all(name)?;
    file.write_all(text.as_bytes())
}
