pub fn fnv1a_32(buf: [u8; 8], len: usize) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in &buf[..len] { h = (h ^ b as u32).wrapping_mul(0x0100_0193); }
    h
}
