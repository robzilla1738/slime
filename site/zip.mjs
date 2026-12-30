// Zero-dependency deterministic ZIP (STORE / method 0, IEEE CRC-32) builder.
// Works offline in any browser and in Node.js with zero external packages.

const encoder = new TextEncoder();
const CRC_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  CRC_TABLE[i] = c >>> 0;
}

function crc32(bytes) {
  let c = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function writeU16(view, offset, val) {
  view.setUint16(offset, val & 0xffff, true);
}

function writeU32(view, offset, val) {
  view.setUint32(offset, val >>> 0, true);
}

/**
 * Builds a deterministic uncompressed ZIP archive from a `{ path: string | Uint8Array }` map.
 * @param {Record<string, string | Uint8Array>} files
 * @returns {Uint8Array}
 */
export function buildZip(files) {
  const entries = Object.keys(files)
    .sort()
    .map((name) => {
      const cleanName = name.replace(/^\/+/, "");
      const nameBytes = encoder.encode(cleanName);
      const raw = files[name];
      const dataBytes = raw instanceof Uint8Array ? raw : encoder.encode(String(raw));
      return { nameBytes, dataBytes, crc: crc32(dataBytes) };
    });

  let localTotal = 0;
  let centralTotal = 0;
  for (const e of entries) {
    localTotal += 30 + e.nameBytes.length + e.dataBytes.length;
    centralTotal += 46 + e.nameBytes.length;
  }
  const out = new Uint8Array(localTotal + centralTotal + 22);
  const view = new DataView(out.buffer);
  let offset = 0;
  const offsets = [];

  for (const e of entries) {
    offsets.push(offset);
    writeU32(view, offset, 0x04034b50); // local header signature
    writeU16(view, offset + 4, 20); // version needed
    writeU16(view, offset + 6, 0x0800); // UTF-8 filename flag
    writeU16(view, offset + 8, 0); // STORE
    writeU16(view, offset + 10, 0); // mod time (deterministic epoch)
    writeU16(view, offset + 12, 0x5821); // mod date 2024-01-01
    writeU32(view, offset + 14, e.crc);
    writeU32(view, offset + 18, e.dataBytes.length);
    writeU32(view, offset + 22, e.dataBytes.length);
    writeU16(view, offset + 26, e.nameBytes.length);
    writeU16(view, offset + 28, 0); // extra length
    out.set(e.nameBytes, offset + 30);
    out.set(e.dataBytes, offset + 30 + e.nameBytes.length);
    offset += 30 + e.nameBytes.length + e.dataBytes.length;
  }

  const centralStart = offset;
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    writeU32(view, offset, 0x02014b50); // central dir signature
    writeU16(view, offset + 4, 20);
    writeU16(view, offset + 6, 20);
    writeU16(view, offset + 8, 0x0800); // UTF-8
    writeU16(view, offset + 10, 0); // STORE
    writeU16(view, offset + 12, 0);
    writeU16(view, offset + 14, 0x5821);
    writeU32(view, offset + 16, e.crc);
    writeU32(view, offset + 20, e.dataBytes.length);
    writeU32(view, offset + 24, e.dataBytes.length);
    writeU16(view, offset + 28, e.nameBytes.length);
    writeU16(view, offset + 30, 0);
    writeU16(view, offset + 32, 0);
    writeU16(view, offset + 34, 0);
    writeU16(view, offset + 36, 0);
    writeU32(view, offset + 38, 0);
    writeU32(view, offset + 42, offsets[i]);
    out.set(e.nameBytes, offset + 46);
    offset += 46 + e.nameBytes.length;
  }

  writeU32(view, offset, 0x06054b50); // EOCD signature
  writeU16(view, offset + 4, 0);
  writeU16(view, offset + 6, 0);
  writeU16(view, offset + 8, entries.length);
  writeU16(view, offset + 10, entries.length);
  writeU32(view, offset + 12, centralTotal);
  writeU32(view, offset + 16, centralStart);
  writeU16(view, offset + 20, 0);
  return out;
}
