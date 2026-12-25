//! Link only the required freestanding math functions. No host imports or sysroot.
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub fn prepare(dir: &Path, ir: &str) -> io::Result<(Vec<PathBuf>, Vec<String>)> {
    let needs = |name: &str| ir.contains(&format!("call float @__slime_{name}f("));
    let wide = |name: &str| ir.contains(&format!("call double @__slime_{name}("));
    let names = ["pow", "exp", "log", "log2", "atan2", "tan", "sin", "cos", "round"];
    if !names.iter().any(|name| needs(name) || wide(name)) {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut sources = Vec::new();
    let mut flags = vec![
        "-ffreestanding".to_owned(),
        "-ffp-contract=off".to_owned(),
        "-fvisibility=hidden".to_owned(),
    ];
    for name in names.into_iter().chain(["atan", "scalbn"]) {
        flags.push(format!("-D{name}=__slime_{name}"));
        flags.push(format!("-D{name}f=__slime_{name}f"));
    }
    macro_rules! stage {
        ($($name:literal),+) => {
            $(fs::write(dir.join($name), include_bytes!($name))?;
              if $name.ends_with(".c") { sources.push(dir.join($name)); })+
        }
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
    if needs("log2") {
        stage!("log2f.c", "log2f_data.h", "log2f_data.c");
    }
    if wide("log2") {
        stage!("log2.c", "log2_data.h", "log2_data.c");
    }
    if needs("atan2") {
        stage!("atan2f.c", "atanf.c");
    }
    if wide("atan2") {
        stage!("atan2.c", "atan.c");
    }
    if needs("round") {
        stage!("roundf.c");
    }
    if wide("round") {
        stage!("round.c");
    }
    let trig32 = needs("sin") || needs("cos");
    let trig64 = wide("sin") || wide("cos");
    if trig32 || trig64 || needs("tan") || wide("tan") {
        stage!("__rem_pio2_large.c", "scalbn.c");
    }
    if trig32 || needs("tan") {
        stage!("__rem_pio2f.c");
    }
    if trig64 || wide("tan") {
        stage!("__rem_pio2.c");
    }
    if needs("tan") {
        stage!("tanf.c", "__tandf.c");
    }
    if wide("tan") {
        stage!("tan.c", "__tan.c");
    }
    if trig32 {
        stage!("__sindf.c", "__cosdf.c");
    }
    if trig64 {
        stage!("__sin.c", "__cos.c");
    }
    if needs("sin") {
        stage!("sinf.c");
    }
    if needs("cos") {
        stage!("cosf.c");
    }
    if wide("sin") {
        stage!("sin.c");
    }
    if wide("cos") {
        stage!("cos.c");
    }
    Ok((sources, flags))
}

// Retain the applicable MIT notice even in stripped standalone builds.
pub fn add_notice(path: &Path, ir: &str) -> io::Result<()> {
    let license = include_str!("COPYRIGHT")
        .split("Authors/contributors")
        .next()
        .expect("splitting the license yields at least one section");
    let mut text = format!("Copyright (c) 2017-2018, Arm Limited.\n{license}");
    if ["sin", "cos", "tan", "atan2"].iter().any(|name| {
        ir.contains(&format!("call float @__slime_{name}f("))
            || ir.contains(&format!("call double @__slime_{name}("))
    }) {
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
