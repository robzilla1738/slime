import { hash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

export async function loadImporter(wasm) {
  const source = pathToFileURL(wasm);
  const { loadSlimeImporter } = await import(new URL("slime_importer.mjs", source));
  const api = await loadSlimeImporter(await readFile(source));
  if (api.probe_u8_stride([1, 2]) !== 2) throw new Error("unexpected importer ABI");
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

export function parseImport(api, bytes) {
  let data;
  try {
    const text = decoder.decode(bytes);
    if (!envelope.test(text)) throw new SyntaxError();
    data = JSON.parse(text);
  } catch {
    throw new Problem(400, "invalid_json");
  }
  if (!requestId.test(data.req_id)) throw new Problem(400, "invalid_req_id");
  const lines = data.csv.split("\n");
  if (lines.at(-1) === "") lines.pop();
  if (!lines.length || lines.length > 256) throw new Problem(400, "invalid_row_count");
  const rows = [];
  // Bounded by 256 rows of at most two 20-character integers plus separators.
  let normalized = "";
  const row = { id: 0n, cents: 0n, err_start: 0n, err_end: 0n };
  for (const line of lines) {
    if (line.length > 64 || !api.parse_line_into(Buffer.from(line), rows.length + 1, 0, row)) {
      throw new Problem(400, "invalid_csv");
    }
    rows.push({ id: row.id, cents: row.cents });
    normalized += `${row.id},${row.cents}\n`;
  }
  return { reqId: data.req_id, rows, hash: hash("sha256", normalized, "hex") };
}
