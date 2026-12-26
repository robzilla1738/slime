// Cross the ARM64 scatter/run boundary with narrow columns and independently
// chosen masks per chunk. Use only the public C ABI to inspect survivors.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";

const source = `
@copy
struct Batch { aisle: u8, bin: u16, stock: u32, ttl: u32, serial: u64 }

struct Warehouse { rows: columns<Batch> }

@export
pub fn fill(mut world: Warehouse, ages: [u32], n: u32) {
    let mut rows = columns.<Batch>.with_capacity(n)
    let mut code = 65535u16
    for i in 0u32..n {
        let _ = rows.try_push(Batch {
            aisle: (i % 251u32).to_u8(),
            bin: code,
            stock: i.wrapping_mul(2654435761u32),
            ttl: ages[i],
            serial: 987654321012345678u64 + i.to_u64(),
        })
        code = code.wrapping_sub(1u16)
    }
    world.rows = rows
}

@export
@no_alloc
pub fn age(mut world: Warehouse, factor: u32) {
    world.rows.retain_mut(|mut batch| {
        batch.bin = batch.bin.wrapping_add(257u16)
        batch.stock = batch.stock.wrapping_mul(factor).wrapping_add(batch.ttl)
        batch.ttl = batch.ttl.wrapping_sub(1u32)
        batch.ttl != 0u32
    })
}

@export
@no_alloc
pub fn dump(mut world: Warehouse, mut out: [u64]) -> u32 {
    let mut i = 0u32
    for batch in world.rows {
        out[i] = batch.aisle.to_u64()
        out[i + 1u32] = batch.bin.to_u64()
        out[i + 2u32] = batch.stock.to_u64()
        out[i + 3u32] = batch.ttl.to_u64()
        out[i + 4u32] = batch.serial
        i += 5u32
    }
    i
}
`;
const oracle = String.raw`
#include "irregular.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct { uint32_t index, stock, ttl; } Row;

int main(void) {
    unsigned cases = 0, checked = 0;
    int length;
    while ((length = getchar()) != EOF) {
        uint8_t input[255];
        uint32_t ages[255];
        Row rows[255];
        uint64_t words[255 * 5];
        unsigned n = (unsigned)length;
        if (fread(input, 1, n, stdin) != n) return 2;
        for (unsigned i = 0; i < n; i++) {
            ages[i] = input[i];
            rows[i] = (Row){i, i * 2654435761u, ages[i]};
        }
        Warehouse world = {0};
        fill(&world, (SlimeSlice_U32){ages, n}, n);
        for (unsigned pass = 1; pass <= 3; pass++) {
            uint32_t factor = 31 * pass;
            age(&world, factor);
            unsigned write = 0;
            for (unsigned i = 0; i < n; i++) {
                Row row = rows[i];
                row.stock = row.stock * factor + row.ttl;
                if (--row.ttl) rows[write++] = row;
            }
            n = write;
            uint32_t count = dump(&world, (SlimeMutSlice_U64){words, 255 * 5});
            if (count != 5 * n) {
                fprintf(stderr, "case %u pass %u expected %u words, got %" PRIu32 "\n",
                        cases, pass, 5 * n, count);
                return 1;
            }
            for (unsigned i = 0; i < n; i++) {
                unsigned id = rows[i].index;
                uint64_t expected[] = {id % 251, (uint16_t)(65535 - id + pass * 257),
                    rows[i].stock, rows[i].ttl, UINT64_C(987654321012345678) + id};
                for (unsigned j = 0; j < 5; j++) {
                    uint64_t actual = words[5 * i + j];
                    if (actual != expected[j]) {
                        fprintf(stderr, "case %u pass %u row %u field %u expected %" PRIu64
                                ", got %" PRIu64 "\n", cases, pass, i, j, expected[j], actual);
                        return 1;
                    }
                }
            }
            checked += n;
        }
        slime_warehouse_destroy(&world);
        cases++;
    }
    printf("%u %u\n", cases, checked);
}
`;

const hash = data => createHash("sha256").update(data).digest("hex");
const bin = resolve(process.argv[2] ?? "target/release/slime");
const compiler = hash(readFileSync(bin));
assert.equal(process.arch, "arm64");
const cpu = process.platform === "darwin" ? "apple-m1" : "generic";
const scratch = mkdtempSync(join(tmpdir(), "slime-irregular-"));
const file = name => join(scratch, name);
writeFileSync(file("irregular.slime"), source);
writeFileSync(file("reference.c"), oracle);
execFileSync(bin, ["build", file("irregular.slime"), "--lib", "--target", "c", "--release",
  "--target-cpu", cpu, "--emit-llvm", "--out", scratch], {timeout:60000});
const ir = readFileSync(file("irregular.ll"), "utf8");
for (const op of ["@llvm.aarch64.neon.addp", "@llvm.cttz.i64", "@llvm.memmove"]) {
  assert(ir.includes(op), "missing " + op);
}
for (const bits of [8, 16, 32, 64]) {
  for (const phase of [0, 1]) {
    const lanes = [0, 2, 4, 6].map(i => "i32 " + (i + phase)).join(", ");
    const shuffle = new RegExp(`shufflevector <8 x i${bits}> [^,]+, <8 x i${bits}> poison, <4 x i32> <${lanes}>`);
    assert.match(ir, shuffle,
      `missing alternating i${bits} shuffle for phase ${phase}`);
  }
}
const archive = file("libirregular.a");
execFileSync(process.env.CC ?? "clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
  file("reference.c"), archive, "-o", file("reference")], {timeout:60000});

let seed = 0x6321ea57;
function shuffled(count) {
  const bits = Array.from({length:64}, (_, i) => Number(i < count));
  for (let i = 63; i > 0; i--) {
    seed ^= seed << 13; seed ^= seed >>> 17; seed ^= seed << 5;
    const j = (seed >>> 0) % (i + 1);
    [bits[i], bits[j]] = [bits[j], bits[i]];
  }
  return bits;
}

const packets = [];
let expectedRows = 0;
function enqueue(tail, ...chunks) {
  const n = 192 + tail;
  const packet = Buffer.alloc(n + 1);
  packet[0] = n;
  for (let i = 0; i < n; i++) {
    const keep = chunks[i >>> 6][i % 64];
    const rounds = keep ? 1 + ((i * 7 + packets.length) % 3) : 0;
    packet[i + 1] = rounds + 1;
    expectedRows += rounds;
  }
  packets.push(packet);
}

const lanes = fn => Array.from({length:64}, (_, i) => Number(fn(i)));
for (let k = 0; k <= 64; k++) {
  for (let tail = 0; tail < 64; tail++) {
    // Invert mask XOR (mask >> 1) to prescribe exactly k transitions.
    const transitions = shuffled(k);
    for (let i = 62; i >= 0; i--) transitions[i] ^= transitions[i + 1];
    enqueue(tail, shuffled(k), transitions, shuffled(64 - k), shuffled(32));
  }
}
const irregular = packets.length;
for (let hole = 0; hole < 64; hole++) {
  const prefix = lanes(i => i !== hole);
  const isolated = lanes(i => i === hole);
  const odds = lanes(i => i % 2);
  const evens = lanes(i => !(i % 2));
  // Every isolated pair, and both alternating phases after a single hole.
  enqueue(hole, prefix, odds, evens, isolated);
  for (let j = hole + 2; j < 64; j++) {
    const pair = lanes(i => i === hole || i === j);
    enqueue(j, prefix, pair, isolated, pair);
  }
  // Runs straddle two boundaries. Moving by one may overlap the unread input.
  for (let width = 1; width <= 8; width++) {
    const edge = lanes(i => i < width || i >= 64 - width);
    const interior = lanes(i => (i + hole) % 16 < width);
    enqueue(hole, prefix, edge, edge, interior);
    enqueue(hole, prefix, interior, edge, edge);
  }
}
const input = Buffer.concat(packets);
const output = execFileSync(file("reference"), [], {input, encoding:"utf8", timeout:60000});
const [cases, rows] = output.trim().split(" ").map(Number);
assert.equal(cases, packets.length);
assert.equal(rows, expectedRows);
assert.equal(hash(readFileSync(bin)), compiler);
console.log(JSON.stringify({compiler, driver:hash(readFileSync(import.meta.filename)), cpu,
  archive:hash(readFileSync(archive)), inputs:hash(input), irregular, cases, passes:cases * 3, rows}));
