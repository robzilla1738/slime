export function crc8(buf: readonly number[], len: number): number {
  let crc = 0;
  for (let i = 0; i < len; i++) {
    crc ^= buf[i] & 0xff;
    for (let b = 0; b < 8; b++) {
      crc = (crc & 0x80) !== 0 ? ((crc << 1) ^ 0x07) & 0xff : (crc << 1) & 0xff;
    }
  }
  return crc;
}
