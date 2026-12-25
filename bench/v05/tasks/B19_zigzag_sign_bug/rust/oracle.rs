pub fn zz_dec(z: u32) -> i32 { ((z >> 1) as i32) ^ -((z & 1) as i32) }
