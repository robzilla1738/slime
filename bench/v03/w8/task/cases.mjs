// Public examples use fixed oracle values and byte counts from the Lens contract.
const first = Buffer.from('{"ts_ms":42,"level":"ERROR","component":"ápi","msg":"🚀"}');
const last = Buffer.from('{"ts_ms":9223372036854775807,"level":"ERROR","component":"ápi","msg":""}');
const input = (bytes, status, error = 0, field = 0, declared = bytes.length) =>
  ({ bytes, declared, status, error, field });
const valid = (bytes, timestamp, level, component, length = bytes.length) =>
  ({ ...input(bytes, 0), timestamp, level, component, length });

export const offset = 9007199254741049n;
export const records = [
  valid(Buffer.concat([first, Buffer.from("\r")]), 42n, 3, 3346289526, first.length),
  input(Buffer.alloc(0), 1),
  input(Buffer.from([123, 34, 0xc0, 0x80]), 3, 2),
  input(Buffer.from('{"ts_ms":01}'), 9, 9, 1),
  input(Buffer.from('{"ts_ms":9223372036854775808}'), 9, 9, 1),
  input(Buffer.from("abc"), 14, 0, 0, 4),
  input(Buffer.alloc(0), 2, 65536, 0, 0xffffffff),
  valid(Buffer.from('{"ts_ms":42,"level":"INFO","component":"api","msg":"ok"}'), 42n, 1, 946514567),
  valid(last, 9223372036854775807n, 3, 3346289526),
  valid(Buffer.concat([first, Buffer.alloc(65536 - first.length, 32), Buffer.from("\r")]),
    42n, 3, 3346289526, 65536),
  input(Buffer.alloc(65537, 32), 2, 65536),
];

export const selections = [
  { mask: 8, component: 3346289526, start: 42n, end: 9223372036854775807n, indices: [0, 8, 9] },
  { mask: 15, component: 0, start: 42n, end: 42n, indices: [0, 7, 9] },
  { mask: 15, component: 946514567, start: 0n, end: 42n, indices: [7] },
  { mask: 15, component: 0, start: 1n, end: 0n, indices: [] },
];
