//! Fast zero-dependency slicing-by-8 CRC32C (Castagnoli `0x82f63b78`).

const POLY: u32 = 0x82f6_3b78;

const fn build_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            if (c & 1) != 0 {
                c = (c >> 1) ^ POLY;
            } else {
                c >>= 1;
            }
            j += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut s = 1;
    while s < 8 {
        let mut i = 0;
        while i < 256 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
            i += 1;
        }
        s += 1;
    }
    t
}

static TABLES: [[u32; 256]; 8] = build_tables();

/// Computes the CRC32C (Castagnoli) checksum of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_update(0, data)
}

/// Incrementally updates a CRC32C checksum with `data`.
pub fn crc32c_update(seed: u32, data: &[u8]) -> u32 {
    let mut crc = !seed;
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let d0 = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) ^ crc;
        let d1 = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc = TABLES[7][(d0 & 0xff) as usize]
            ^ TABLES[6][((d0 >> 8) & 0xff) as usize]
            ^ TABLES[5][((d0 >> 16) & 0xff) as usize]
            ^ TABLES[4][(d0 >> 24) as usize]
            ^ TABLES[3][(d1 & 0xff) as usize]
            ^ TABLES[2][((d1 >> 8) & 0xff) as usize]
            ^ TABLES[1][((d1 >> 16) & 0xff) as usize]
            ^ TABLES[0][(d1 >> 24) as usize];
    }
    for &b in chunks.remainder() {
        crc = TABLES[0][((crc ^ u32::from(b)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}
