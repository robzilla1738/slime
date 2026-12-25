pub fn crc8(buf: [u8; 9], len: usize) -> u8 {
    let mut crc = 0u8;
    for &byte in &buf[..len] {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
        }
    }
    crc
}
