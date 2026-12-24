//! Link only the required freestanding math functions. No host imports or sysroot.
use std::{
    fs,
    io::{self, Write},
    path::Path,
    process::Command,
};

pub fn prepare(cmd: &mut Command, dir: &Path, ir: &str) -> io::Result<bool> {
    let needs = |name: &str| ir.contains(&format!("call float @__slime_{name}f("));
    let wide = |name: &str| ir.contains(&format!("call double @__slime_{name}("));
    let names = ["pow", "exp", "log", "atan2", "tan"];
    if !names.iter().any(|name| needs(name) || wide(name)) {
        return Ok(false);
    }
    macro_rules! stage {
        ($($name:literal),+) => {
            $(fs::write(dir.join($name), include_bytes!($name))?;
              if $name.ends_with(".c") { cmd.arg(dir.join($name)); })+
        }
    }
    cmd.args([
        "-x",
        "c",
        "-ffreestanding",
        "-ffp-contract=off",
        "-fvisibility=hidden",
        "-I",
    ])
    .arg(dir);
    for name in names.into_iter().chain(["atan", "scalbn"]) {
        cmd.arg(format!("-D{name}=__slime_{name}"));
        cmd.arg(format!("-D{name}f=__slime_{name}f"));
    }
    stage!("math.h", "features.h", "libm.h");
    if needs("pow") || needs("exp") {
        stage!("exp2f_data.h", "exp2f_data.c");
    }
    if wide("pow") || wide("exp") {
        stage!("exp_data.h", "exp_data.c");
    }
    if needs("pow") {
        stage!("powf.c", "powf_data.h", "powf_data.c");
    }
    if wide("pow") {
        stage!("pow.c", "pow_data.h", "pow_data.c");
    }
    if needs("exp") {
        stage!("expf.c");
    }
    if wide("exp") {
        stage!("exp.c");
    }
    if needs("log") {
        stage!("logf.c", "logf_data.h", "logf_data.c");
    }
    if wide("log") {
        stage!("log.c", "log_data.h", "log_data.c");
    }
    if needs("atan2") {
        stage!("atan2f.c", "atanf.c");
    }
    if wide("atan2") {
        stage!("atan2.c", "atan.c");
    }
    if needs("tan") || wide("tan") {
        stage!("__rem_pio2_large.c", "scalbn.c");
    }
    if needs("tan") {
        stage!("tanf.c", "__tandf.c", "__rem_pio2f.c");
    }
    if wide("tan") {
        stage!("tan.c", "__tan.c", "__rem_pio2.c");
    }
    Ok(true)
}

// Retain the applicable MIT notice even in stripped standalone builds.
pub fn add_notice(path: &Path, ir: &str) -> io::Result<()> {
    let license = include_str!("COPYRIGHT")
        .split("Authors/contributors")
        .next()
        .expect("splitting the license yields at least one section");
    let mut text = format!("Copyright (c) 2017-2018, Arm Limited.\n{license}");
    if ir.contains("call float @__slime_tan")
        || ir.contains("call double @__slime_tan")
        || ir.contains("call float @__slime_atan2")
        || ir.contains("call double @__slime_atan2")
    {
        text.push_str(include_str!("SUN-NOTICES"));
    }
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
