import { hash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

// Pre-allocated scratch buffers in WASM linear memory eliminate per-line
// DataView, Buffer, Array, and slab-Map churn inside generated JS bindings.
const MAX_LINE_BYTES = 192; // max 64 UTF-16 code units -> <= 192 UTF-8 bytes
const utf8Scratch = new Uint8Array(MAX_LINE_BYTES);
const textEncoder = new TextEncoder();

function createWasmScratch(api) {
  const { memory, exports } = api;
  const linePtr = memory.slabAlloc(MAX_LINE_BYTES * 4, 4);
  const parsedPtr = memory.slabAlloc(48, 8);
  const summaryPtr = memory.slabAlloc(80, 8);
  let cachedBuffer = memory.buffer;
  let dv = new DataView(cachedBuffer);
  let u32 = new Uint32Array(cachedBuffer);
  const sync = () => {
    if (memory.buffer !== cachedBuffer) {
      cachedBuffer = memory.buffer;
      dv = new DataView(cachedBuffer);
      u32 = new Uint32Array(cachedBuffer);
    }
    return { dv, u32 };
  };
  return {
    linePtr, parsedPtr, summaryPtr, sync,
    parseLine: exports.slime_importer_parse_line,
    applyRow: exports.slime_importer_apply_row,
  };
}

export async function loadImporter(wasm) {
  const source = pathToFileURL(wasm);
  const { loadSlimeImporter } = await import(new URL("slime_importer.mjs", source));
  const api = await loadSlimeImporter(await readFile(source));
  if (api.probe_u8_stride([1, 2]) !== 2) throw new Error("unexpected importer ABI");
  api._scratch = createWasmScratch(api);
  return api;
}

export class Problem extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

export const requestId = /^[a-zA-Z0-9_-]{1,64}$/;

// Reject nesting and duplicate keys before JSON.parse. The envelope contains
// exactly two strings. Escape validity is left to the platform JSON parser.
const envelope = /^\s*\{\s*"(req_id|csv)"\s*:\s*"(?:[^"\\]|\\.)*"\s*,\s*"(?!\1")(?:req_id|csv)"\s*:\s*"(?:[^"\\]|\\.)*"\s*\}\s*$/;

// Non-streaming decode resets UTF-8 state for each complete request.
const decoder = new TextDecoder("utf-8", { fatal: true });

function parseLineRaw(scratch, line, recordNum) {
  if (line.length > 64) throw new Problem(400, "invalid_csv");
  const { u32 } = scratch.sync();
  const base = scratch.linePtr >> 2;
  let len = line.length;
  let ascii = true;
  for (let i = 0; i < len; i++) {
    const code = line.charCodeAt(i);
    if (code >= 128) {
      ascii = false;
      break;
    }
    u32[base + i] = code;
  }
  if (!ascii) {
    len = textEncoder.encodeInto(line, utf8Scratch).written;
    for (let i = 0; i < len; i++) u32[base + i] = utf8Scratch[i];
  }
  const { dv } = scratch.sync();
  dv.setBigUint64(scratch.parsedPtr, 0n, true);
  dv.setBigInt64(scratch.parsedPtr + 8, 0n, true);
  dv.setBigUint64(scratch.parsedPtr + 16, 0n, true);
  dv.setBigUint64(scratch.parsedPtr + 24, 0n, true);
  dv.setUint32(scratch.parsedPtr + 32, 0, true);
  dv.setUint32(scratch.parsedPtr + 36, 0, true);
  dv.setUint32(scratch.parsedPtr + 40, 0, true);
  dv.setUint32(scratch.parsedPtr + 44, 0, true);
  const ok = scratch.parseLine(scratch.linePtr, len, BigInt(recordNum), 0n, scratch.parsedPtr) >>> 0;
  if (!ok) throw new Problem(400, "invalid_csv");
  const outDv = scratch.sync().dv;
  return [outDv.getBigUint64(scratch.parsedPtr, true), outDv.getBigInt64(scratch.parsedPtr + 8, true)];
}

function parseEnvelope(bytes) {
  let data;
  try {
    const text = decoder.decode(bytes);
    if (!envelope.test(text)) throw new SyntaxError();
    data = JSON.parse(text);
  } catch {
    throw new Problem(400, "invalid_json");
  }
  if (!requestId.test(data.req_id)) throw new Problem(400, "invalid_req_id");
  const csv = data.csv;
  if (!csv.length) throw new Problem(400, "invalid_row_count");
  return data;
}

function forEachCsvLine(csv, fn) {
  let start = 0;
  let count = 0;
  const end = csv.endsWith("\n") ? csv.length - 1 : csv.length;
  if (end === 0) throw new Problem(400, "invalid_row_count");
  while (start <= end) {
    if (count >= 256) throw new Problem(400, "invalid_row_count");
    let nl = csv.indexOf("\n", start);
    if (nl === -1 || nl > end) nl = end;
    fn(csv.slice(start, nl), ++count);
    if (nl === end) break;
    start = nl + 1;
  }
  return count;
}

export function parseImportInto(api, bytes, arena, slot, deadline) {
  const data = parseEnvelope(bytes);
  const scratch = api._scratch;
  arena.beginImport(slot, data.req_id, deadline);
  let normalized = "";
  const rowCount = forEachCsvLine(data.csv, (line, num) => {
    const [id, cents] = parseLineRaw(scratch, line, num);
    arena.writeRow(slot, num - 1, id, cents);
    normalized += `${id},${cents}\n`;
  });
  arena.finishImport(slot, rowCount, hash("sha256", normalized, "hex"));
}

export function parseImport(api, bytes) {
  const data = parseEnvelope(bytes);
  const scratch = api._scratch;
  const rows = [];
  let normalized = "";
  forEachCsvLine(data.csv, (line, num) => {
    const [id, cents] = parseLineRaw(scratch, line, num);
    rows.push({ id, cents });
    normalized += `${id},${cents}\n`;
  });
  return { reqId: data.req_id, rows, hash: hash("sha256", normalized, "hex") };
}
