pub fn hash1(b: u8) -> u32 { (0u32 ^ b as u32).wrapping_mul(0x0100_0193) }
