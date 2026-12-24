#!/usr/bin/env node
/**
 * Fast Node.js CLI runner for compiled freestanding Slime `.wasm` modules.
 *
 * Examples:
 *   node runtime/slime-rt-web/run_wasm.mjs kernel.wasm --call add --arg i32:20 --arg i32:22
 *   node runtime/slime-rt-web/run_wasm.mjs kernel.wasm --call fill --read-mem 0:4:f32
 *   node runtime/slime-rt-web/run_wasm.mjs kernel.wasm --list-exports --budget-kb 15
 *   node runtime/slime-rt-web/run_wasm.mjs kernel.wasm --call main --json
 */

import { readFile } from "node:fs/promises";
import { loadSlimeWasm, SlimeTrapError } from "./slime_host.mjs";

function printHelp() {
  console.log(`Usage: run_wasm.mjs <file.wasm> [options]

Options:
  --call <export>          Exported function to invoke
  --arg <spec>             Typed arg: i32:N | u32:N | i64:N | f32:N | f64:N | <num> (repeatable)
  --read-mem <spec>        Read linear memory: <offset>:<count>[:type] (default type u8, repeatable)
  --read-str <spec>        Read UTF-8 slice: <offset>:<len> (repeatable)
  --read-cstr <offset>     Read NUL-terminated UTF-8 string from offset (repeatable)
  --write-str <str>        Allocate & write UTF-8 string via bump allocator before call
  --list-exports           Include module exports in output
  --no-call                Only load, inspect, and measure sizes
  --budget-kb <num>        Fail (exit 1) if raw size exceeds <num> KiB
  --gzip-budget-kb <num>   Fail (exit 1) if gzipped size exceeds <num> KiB
  --json                   Emit machine-readable JSON output
  -h, --help               Show this help
`);
}

const STRICT_INT_RE = /^[+-]?(?:0[xX][0-9a-fA-F]+|0[bB][01]+|0[oO][0-7]+|[0-9]+)$/;
const STRICT_UINT_RE = /^\+?(?:0[xX][0-9a-fA-F]+|0[bB][01]+|0[oO][0-7]+|[0-9]+)$/;

const I32_MIN = -(1n << 31n);
const I32_MAX = (1n << 31n) - 1n;
const U32_MAX = (1n << 32n) - 1n;
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;
const U64_MAX = (1n << 64n) - 1n;

function parseStrictNonNegInt(raw, label) {
  if (raw === "" || !STRICT_UINT_RE.test(raw)) {
    throw new Error(`Invalid ${label}: "${raw}"`);
  }
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new Error(`Invalid ${label}: "${raw}"`);
  }
  return n;
}

function parseNonNegFinite(raw, label) {
  if (raw.trim() === "") {
    throw new Error(`Invalid ${label}: empty value`);
  }
  const n = Number(raw);
  if (!Number.isFinite(n) || n < 0) {
    throw new Error(`Invalid ${label}: "${raw}" (expected finite number >= 0)`);
  }
  return n;
}

function parseFloatValue(raw, spec, label) {
  if (raw.trim() === "") {
    throw new Error(`Invalid ${label} arg: "${spec}"`);
  }
  const n = Number(raw);
  if (!Number.isFinite(n) && raw !== "NaN" && raw !== "Infinity" && raw !== "-Infinity") {
    throw new Error(`Invalid ${label} arg: "${spec}"`);
  }
  return n;
}

function parseArg(spec) {
  const colon = spec.indexOf(":");
  if (colon === -1) {
    if (spec.trim() === "") {
      throw new Error(`Invalid numeric argument: "${spec}"`);
    }
    const num = Number(spec);
    if (!Number.isFinite(num)) {
      throw new Error(`Invalid numeric argument: "${spec}"`);
    }
    return num;
  }
  const type = spec.slice(0, colon).toLowerCase();
  const raw = spec.slice(colon + 1);
  if (raw === "") {
    throw new Error(`Missing value in typed arg: "${spec}"`);
  }
  switch (type) {
    case "i32": {
      if (!STRICT_INT_RE.test(raw)) throw new Error(`Invalid i32 arg: "${spec}"`);
      const v = BigInt(raw);
      if (v < I32_MIN || v > I32_MAX) throw new Error(`i32 arg out of range: "${spec}"`);
      return Number(v) | 0;
    }
    case "u32": {
      if (!STRICT_UINT_RE.test(raw)) throw new Error(`Invalid u32 arg: "${spec}"`);
      const v = BigInt(raw);
      if (v < 0n || v > U32_MAX) throw new Error(`u32 arg out of range: "${spec}"`);
      return Number(v) >>> 0;
    }
    case "i64": {
      if (!STRICT_INT_RE.test(raw)) throw new Error(`Invalid i64 arg: "${spec}"`);
      const v = BigInt(raw);
      if (v < I64_MIN || v > I64_MAX) throw new Error(`i64 arg out of range: "${spec}"`);
      return v;
    }
    case "u64": {
      if (!STRICT_UINT_RE.test(raw)) throw new Error(`Invalid u64 arg: "${spec}"`);
      const v = BigInt(raw);
      if (v < 0n || v > U64_MAX) throw new Error(`u64 arg out of range: "${spec}"`);
      return v;
    }
    case "f32":
      return Math.fround(parseFloatValue(raw, spec, "f32"));
    case "f64":
      return parseFloatValue(raw, spec, "f64");
    default:
      throw new Error(`Unsupported arg type "${type}" in "${spec}"`);
  }
}

function parseReadMem(spec) {
  const parts = spec.split(":");
  if (parts.length < 2 || parts.length > 3) {
    throw new Error(`Invalid --read-mem spec "${spec}" (expected offset:count[:type])`);
  }
  const offset = parseStrictNonNegInt(parts[0], "--read-mem offset");
  const count = parseStrictNonNegInt(parts[1], "--read-mem count");
  const type = (parts[2] ?? "u8").toLowerCase();
  return { offset, count, type };
}

function parseReadStr(spec) {
  const parts = spec.split(":");
  if (parts.length !== 2) {
    throw new Error(`Invalid --read-str spec "${spec}" (expected offset:len)`);
  }
  const offset = parseStrictNonNegInt(parts[0], "--read-str offset");
  const len = parseStrictNonNegInt(parts[1], "--read-str len");
  return { offset, len };
}

function parseCli(argv) {
  const opts = {
    file: null,
    call: null,
    noCall: false,
    args: [],
    readMem: [],
    readStr: [],
    readCStr: [],
    writeStrs: [],
    listExports: false,
    budgetKb: null,
    gzipBudgetKb: null,
    json: false,
  };

  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${a}`);
      return argv[++i];
    };
    switch (a) {
      case "-h":
      case "--help":
        printHelp();
        process.exit(0);
        break;
      case "--call":
        opts.call = next();
        break;
      case "--arg":
        opts.args.push(parseArg(next()));
        break;
      case "--read-mem":
        opts.readMem.push(parseReadMem(next()));
        break;
      case "--read-str":
        opts.readStr.push(parseReadStr(next()));
        break;
      case "--read-cstr":
        opts.readCStr.push(parseStrictNonNegInt(next(), "--read-cstr offset"));
        break;
      case "--write-str":
        opts.writeStrs.push(next());
        break;
      case "--list-exports":
        opts.listExports = true;
        break;
      case "--no-call":
        opts.noCall = true;
        break;
      case "--budget-kb":
        opts.budgetKb = parseNonNegFinite(next(), "--budget-kb");
        break;
      case "--gzip-budget-kb":
        opts.gzipBudgetKb = parseNonNegFinite(next(), "--gzip-budget-kb");
        break;
      case "--json":
        opts.json = true;
        break;
      default:
        if (a.startsWith("-")) throw new Error(`Unknown option: ${a}`);
        if (opts.file !== null) throw new Error(`Unexpected extra positional arg: ${a}`);
        opts.file = a;
        break;
    }
  }

  if (!opts.file) {
    throw new Error("Missing <file.wasm> path (use --help for usage)");
  }
  return opts;
}

function serializeValue(val) {
  if (typeof val === "bigint") return val.toString();
  if (Array.isArray(val)) return val.map(serializeValue);
  return val;
}

async function main() {
  const opts = parseCli(process.argv.slice(2));
  const bytes = await readFile(opts.file);
  const logs = [];

  const host = await loadSlimeWasm(bytes, {
    onLog: (msg) => logs.push(msg),
  });

  const sizes = await host.measure(9);
  const output = {
    file: opts.file,
    size: {
      raw_bytes: sizes.rawBytes,
      gzip_bytes: sizes.gzipBytes,
      raw_kb: Number(sizes.rawKb.toFixed(3)),
      gzip_kb: sizes.gzipKb === null ? null : Number(sizes.gzipKb.toFixed(3)),
    },
  };

  if (opts.listExports) {
    output.exports = host.listExports();
  }

  if (opts.writeStrs.length > 0) {
    if (!host.memory) throw new Error("--write-str requires exported linear memory");
    output.written_strings = opts.writeStrs.map((s) => host.memory.writeUtf8(s, { nullTerminate: true }));
  }

  let budgetFailed = false;
  if (opts.budgetKb !== null && sizes.rawKb > opts.budgetKb) {
    budgetFailed = true;
    output.budget_error = `raw size ${sizes.rawKb.toFixed(2)} KiB exceeds budget ${opts.budgetKb} KiB`;
  }
  if (opts.gzipBudgetKb !== null && sizes.gzipKb !== null && sizes.gzipKb > opts.gzipBudgetKb) {
    budgetFailed = true;
    output.gzip_budget_error = `gzip size ${sizes.gzipKb.toFixed(2)} KiB exceeds budget ${opts.gzipBudgetKb} KiB`;
  }

  if (!opts.noCall && opts.call) {
    const startNs = process.hrtime.bigint();
    const res = host.call(opts.call, ...opts.args);
    const elapsedNs = process.hrtime.bigint() - startNs;
    output.call = opts.call;
    output.args = opts.args.map(serializeValue);
    output.result = serializeValue(res);
    output.elapsed_ms = Number(elapsedNs) / 1e6;
  }

  if (opts.readMem.length > 0) {
    if (!host.memory) throw new Error("--read-mem requires exported linear memory");
    output.memory = opts.readMem.map(({ offset, count, type }) => ({
      offset,
      count,
      type,
      values: host.memory.readTyped(offset, count, type).map(serializeValue),
    }));
  }

  if (opts.readStr.length > 0) {
    if (!host.memory) throw new Error("--read-str requires exported linear memory");
    output.strings = opts.readStr.map(({ offset, len }) => ({
      offset,
      len,
      value: host.memory.readUtf8(offset, len),
    }));
  }

  if (opts.readCStr.length > 0) {
    if (!host.memory) throw new Error("--read-cstr requires exported linear memory");
    output.cstrings = opts.readCStr.map((offset) => ({
      offset,
      value: host.memory.readCString(offset),
    }));
  }

  if (logs.length > 0) {
    output.logs = logs;
  }

  if (opts.json) {
    console.log(JSON.stringify(output, null, 2));
  } else {
    console.log(`file: ${output.file}`);
    console.log(
      `size: ${sizes.rawBytes} B raw (${sizes.rawKb.toFixed(2)} KiB), ${sizes.gzipBytes} B gzip (${sizes.gzipKb.toFixed(2)} KiB)`
    );
    if (output.exports) {
      console.log(
        `exports: ${output.exports.map((e) => `${e.name}:${e.kind}`).join(", ")}`
      );
    }
    if (output.call) {
      console.log(
        `call: ${output.call}(${output.args.join(", ")}) => ${output.result} (${output.elapsed_ms.toFixed(3)} ms)`
      );
    }
    if (output.memory) {
      for (const m of output.memory) {
        console.log(`mem[${m.offset}..+${m.count} ${m.type}]: [${m.values.join(", ")}]`);
      }
    }
    if (output.strings) {
      for (const s of output.strings) {
        console.log(`str[${s.offset}..+${s.len}]: ${JSON.stringify(s.value)}`);
      }
    }
    if (output.cstrings) {
      for (const s of output.cstrings) {
        console.log(`cstr[${s.offset}]: ${JSON.stringify(s.value)}`);
      }
    }
    if (output.logs) {
      for (const line of output.logs) console.log(`log: ${line}`);
    }
    if (output.budget_error) console.error(`ERROR: ${output.budget_error}`);
    if (output.gzip_budget_error) console.error(`ERROR: ${output.gzip_budget_error}`);
  }

  if (budgetFailed) process.exit(1);
}

main().catch((err) => {
  if (err instanceof SlimeTrapError) {
    console.error(err.message);
    process.exit(err.code > 0 && err.code < 126 ? err.code : 1);
  }
  console.error(`ERROR: ${err?.message ?? err}`);
  process.exit(1);
});
