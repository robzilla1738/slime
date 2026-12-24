//! Link only the required freestanding math functions. No host imports or sysroot.
use std::{
    fs,
    io::{self, Write},
    path::Path,
    process::Command,
};

pub fn prepare(cmd: &mut Command, dir: &Path, ir: &str) -> io::Result<bool> {
    let single = ir.contains("call float @__slime_powf(");
    let double = ir.contains("call double @__slime_pow(");
    if !single && !double {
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
        "-Dpow=__slime_pow",
        "-Dpowf=__slime_powf",
        "-I",
    ])
    .arg(dir);
    stage!("math.h", "features.h", "libm.h");
    if single {
        stage!(
            "powf.c",
            "powf_data.h",
            "powf_data.c",
            "exp2f_data.h",
            "exp2f_data.c"
        );
    }
    if double {
        stage!(
            "pow.c",
            "pow_data.h",
            "pow_data.c",
            "exp_data.h",
            "exp_data.c"
        );
    }
    Ok(true)
}

// Retain the applicable MIT notice even in stripped standalone builds.
pub fn add_notice(path: &Path) -> io::Result<()> {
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
