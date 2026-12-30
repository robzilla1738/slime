//! Link only the required freestanding math functions. No host imports or sysroot.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::runtime_embeds::{blobs, gunzip_bytes, gunzip_str};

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
        ($($name:literal => $blob:ident),+) => {
            $(fs::write(dir.join($name), gunzip_bytes(blobs::$blob))?;
              if $name.ends_with(".c") { sources.push(dir.join($name)); })+
        }
    }
    stage_cr!("slime_math.h" => WASM_MATH_SLIME_MATH_H_GZ);
    if need_fmod {
        stage_cr!("slime_math_fmod.c" => WASM_MATH_SLIME_MATH_FMOD_C_GZ);
    }
    if need_half {
        stage_cr!("slime_math_half.c" => WASM_MATH_SLIME_MATH_HALF_C_GZ);
    }
    if need_cr_f32 || need_cr_f64 {
        stage_cr!(
            "slime_math_bf.h" => WASM_MATH_SLIME_MATH_BF_H_GZ,
            "slime_math_tables.h" => WASM_MATH_SLIME_MATH_TABLES_H_GZ,
            "slime_math_bf.c" => WASM_MATH_SLIME_MATH_BF_C_GZ
        );
    }
    if need_cr_f32 {
        stage_cr!("slime_math_f32.c" => WASM_MATH_SLIME_MATH_F32_C_GZ);
    }
    if need_cr_f64 {
        stage_cr!(
            "slime_math_fma.c" => WASM_MATH_SLIME_MATH_FMA_C_GZ,
            "slime_math_f64.c" => WASM_MATH_SLIME_MATH_F64_C_GZ
        );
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
        ($($name:literal => $blob:ident),+) => {
            $(fs::write(dir.join($name), gunzip_bytes(blobs::$blob))?;
              if $name.ends_with(".c") { sources.push(dir.join($name)); })+
        }
    }
    stage!(
        "math.h" => WASM_MATH_MATH_H_GZ,
        "features.h" => WASM_MATH_FEATURES_H_GZ,
        "libm.h" => WASM_MATH_LIBM_H_GZ
    );
    if need_round_f32 {
        stage!("roundf.c" => WASM_MATH_ROUNDF_C_GZ);
    }
    if need_round_f64 {
        stage!("round.c" => WASM_MATH_ROUND_C_GZ);
    }
    Ok((sources, flags))
}

// Retain the applicable MIT notice when musl `round`/`roundf` is linked into wasm32.
pub fn add_notice(path: &Path, _ir: &str) -> io::Result<()> {
    let license_raw = gunzip_str(blobs::WASM_MATH_COPYRIGHT_GZ);
    let license = license_raw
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
