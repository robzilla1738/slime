import {loadLib, type ParseRecordResult} from "./lib.mjs";

// This example can be compiled in an independent NodeNext project.
export async function selectErrors(wasm: Uint8Array, bytes: Uint8Array): Promise<ParseRecordResult | null> {
  const lens = await loadLib(wasm);
  const words = new Uint32Array(Math.ceil(bytes.length / 4));
  new Uint8Array(words.buffer).set(bytes);
  const row = lens.parse_record_packed(words,bytes.length,1n,0n);
  if (row.status !== 0) throw new Error(`Bad record at byte ${row.error_byte_offset}`);
  return lens.matches_filter(row.ts_ms,row.level,row.component_id,8,0,0n,9223372036854775807n)
    ? row : null;
}
