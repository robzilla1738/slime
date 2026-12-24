import type { LibModule, ParseRecordResult } from "./lib.mjs";
import { parseLine, selectRows } from "./client.mjs";

export const parse: (lens: LibModule, input: Uint8Array, declared: number, line: bigint,
  offset: bigint) => ParseRecordResult = parseLine;
export const select: (lens: LibModule, rows: readonly ParseRecordResult[], mask: number,
  component: number, start: bigint, end: bigint, out: Uint32Array) => number = selectRows;
