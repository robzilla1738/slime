//! Check the zlib ABI with a high-bit seed and result, including split binary input.
use std::{env, fs, path::PathBuf, process::Command};

#[test]
fn crc32_preserves_unsigned_high_bits_and_interior_zeroes() {
    let dir = env::temp_dir().join(format!("slime crc word {}", std::process::id()));
    fs::create_dir_all(&dir).expect("make test directory");
    let src = dir.join("probe.c");
    fs::write(
        &src,
        r#"
#include <zlib.h>
#ifdef _WIN32
_Static_assert(sizeof(uLong) == 4, "Windows uses a 32-bit unsigned long");
#endif
int main(void) {
    const Bytef data[] = {0, 1, 0xf0, 0xff, 0, 0xfe};
    uLong partial = crc32(0x80000001UL, data, 3);
    return crc32(partial, data + 3, 3) != 0xc430bd67UL;
}
"#,
    )
    .expect("write zlib probe");
    let exe = dir.join(format!("probe{}", env::consts::EXE_SUFFIX));
    let mut cc = Command::new("clang");
    cc.arg("-std=c11").arg(src).arg("-o").arg(&exe);
    if let Some(root) = env::var_os("SLIME_ZLIB_DIR").map(PathBuf::from) {
        cc.arg("-I")
            .arg(root.join("include"))
            .arg("-L")
            .arg(root.join("lib"));
    }
    if cfg!(target_env = "msvc") {
        cc.args(["-fms-runtime-lib=static", "-lzlib"]);
    } else {
        cc.arg("-lz");
    }
    let built = cc.output().expect("compile zlib probe");
    assert!(built.status.success(), "{built:?}");
    assert!(Command::new(exe)
        .status()
        .expect("run zlib probe")
        .success());
    fs::remove_dir_all(dir).expect("remove test directory");
}
