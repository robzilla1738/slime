use std::{env, fs, path::PathBuf};
fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out.join("value.rs"), "pub const GENERATED: u32 = 29;\n").unwrap();
    fs::write(out.join("greeting.txt"), "cloud\n").unwrap();
    fs::write(out.join("bytes.bin"), [2u8, 3u8, 5u8, 7u8]).unwrap();
}
