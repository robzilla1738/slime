include!(concat!(env!("OUT_DIR"), "/value.rs"));
pub const GREETING: &str = include_str!(concat!(env!("OUT_DIR"), "/greeting.txt"));
pub const WEIGHTS: &[u8; 4] = include_bytes!(concat!(env!("OUT_DIR"), "/bytes.bin"));
pub fn total() -> u32 { GENERATED + WEIGHTS[2] as u32 + GREETING.len() as u32 }
#[test]
fn generated_assets() { assert_eq!(total(), 40); }
