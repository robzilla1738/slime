pub fn zigzag_encode(x: i32) -> u32 { ((x << 1) ^ (x >> 31)) as u32 }
pub fn zigzag_decode(z: u32) -> i32 { ((z >> 1) as i32) ^ -((z & 1) as i32) }
pub fn varint_len(mut z: u32) -> usize {
    let mut n = 1;
    while z >= 128 { z >>= 7; n += 1; }
    n
}
