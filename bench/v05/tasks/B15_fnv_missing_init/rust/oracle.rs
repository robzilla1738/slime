pub fn hash1(b: u8) -> u32 { (0x811c_9dc5u32 ^ b as u32).wrapping_mul(0x0100_0193) }
