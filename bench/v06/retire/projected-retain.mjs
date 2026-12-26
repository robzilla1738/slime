// Project the predicate from mutated fields, then check every survivor through
// the public ABI against a scalar implementation with the original row values.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {endianness, tmpdir} from "node:os";
import {join, resolve} from "node:path";

const comparisons = {gt:">", ge:">=", lt:"<", le:"<=", eq:"==", ne:"!="};
const source = `
@copy
struct Reading { key: f32, value: f32, delta: f32, limit: f32 }
struct Measurements { samples: columns<Reading> }

@export
pub fn populate(mut m: Measurements, input: [f32], n: u32) {
    let mut samples = columns.<Reading>.with_capacity(n)
    for i in 0u32..n {
        let j = i * 3u32
        let _ = samples.try_push(Reading {
            key: i.to_f32(), value: input[j], delta: input[j + 1u32], limit: input[j + 2u32],
        })
    }
    m.samples = samples
}

${Object.entries(comparisons).map(([name, op]) => `
@export
@no_alloc
pub fn keep_${name}(mut m: Measurements, scale: f32) {
    m.samples.retain_mut(|mut row| {
        let old = row.value
        row.value = old * scale
        row.delta = row.value - row.delta
        row.value = old + row.delta
        row.value ${op} row.limit
    })
}
`).join("")}

@export
@no_alloc
pub fn read_bits(mut m: Measurements, mut out: [u32]) -> u32 {
    let mut i = 0u32
    for row in m.samples {
        out[i] = row.key.to_bits()
        out[i + 1u32] = row.value.to_bits()
        out[i + 2u32] = row.delta.to_bits()
        out[i + 3u32] = row.limit.to_bits()
        i += 4u32
    }
    i
}
`;

const reference = String.raw`
#include "projected.h"
#include <inttypes.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { CAP = 8193, PASSES = 3 };
typedef struct { float key, value, delta, limit; } Row;
typedef void (*Filter)(Measurements *, float);
static Filter filters[] = { ${Object.keys(comparisons).map(name => "keep_" + name).join(", ")} };
static unsigned cases, survivors, negative_zero, positive_zero, nans, infinities;

static int keep(unsigned cmp, float x, float y) {
    switch (cmp) {
    case 0: return x > y;
    case 1: return x >= y;
    case 2: return x < y;
    case 3: return x <= y;
    case 4: return x == y;
    case 5: return x != y;
    default: abort();
    }
}

static uint32_t bits(float value) {
    uint32_t word;
    memcpy(&word, &value, sizeof word);
    return word;
}

static void check(Measurements *m, Row *rows, unsigned n, unsigned pass) {
    static uint32_t words[4 * CAP];
    uint32_t count = read_bits(m, (SlimeMutSlice_U32){words, 4 * CAP});
    if (count != 4 * n) {
        fprintf(stderr, "case %u pass %u expected %u rows, got %" PRIu32 " words\n", cases, pass, n, count);
        exit(1);
    }
    for (unsigned i = 0; i < n; i++) {
        Row r = rows[i];
        const float fields[] = {r.key, r.value, r.delta, r.limit};
        for (unsigned j = 0; j < 4; j++) {
            uint32_t got = words[4*i+j], want = bits(fields[j]);
            if (got != want) {
                fprintf(stderr, "case %u pass %u row %u field %u got %08" PRIx32 " expected %08" PRIx32 "\n",
                        cases, pass, i, j, got, want);
                exit(1);
            }
        }
        negative_zero += bits(r.value) == UINT32_C(0x80000000);
        positive_zero += bits(r.value) == 0;
        nans += isnan(r.value) != 0;
        infinities += isinf(r.value) != 0;
    }
    survivors += n;
}

// Set the first comparison outcome independently of row order. Each later
// pass starts with the previous survivors and a different captured scale.
static Row make_row(unsigned cmp, unsigned id, int live) {
    float old = 4.f * (1 + id % 29);
    float limit = id % 2 ? -0.f : 0.f;
    float result = 0.f;
    if (keep(cmp, result, limit) != live) result = keep(cmp, 1.f, limit) == live ? 1.f : -1.f;
    return (Row){id, old, old * 1.25f - result, limit};
}

static void run(unsigned cmp, unsigned n, unsigned lane, unsigned mode) {
    static Row rows[CAP];
    static float input[3 * CAP];
    static const float scales[] = {0.25f, -0.5f, 2.f};
    static const float special[] = {-0.f, +0.f, INFINITY, -INFINITY, NAN, 1.f, -1.f};
    for (unsigned i = 0; i < n; i++) {
        int live = 0;
        switch (mode) {
        case 0: live = i == lane; break;
        case 1: live = i == n - 1 - lane; break;
        case 2: live = i % 64 == lane; break;
        case 3: live = i < 2048 ? i % 64 == lane : i < 4096 || i % 3; break;
        case 4: live = i < 1024 || (i >= 4096 && i % 64 == lane); break;
        case 5: live = i >= lane && (i - lane) % 512 < 3; break;
        case 6: break;
        case 7: live = 1; break;
        case 8: break;
        // Rotate exactly 15, 16 and 17 surviving lanes around the 64-row boundary.
        case 9: live = (i + lane) % 64 < 15 + (i / 64) % 3; break;
        // Keep the unordered lane for !=, or just the ordered lane otherwise.
        case 10: live = i % 64 == lane; break;
        default: abort();
        }
        Row row = make_row(cmp, i, live);
        if (mode == 10 && (cmp == 5 ? live : !live)) row.delta = NAN;
        if (mode == 8) {
            // value = old + (old * scale - delta). Preserve the sign of
            // negative zero and exercise unordered comparison in both operands.
            row.value = i % 2 ? -0.f : +0.f;
            row.delta = special[(i + lane) % 7];
            row.limit = special[(i / 7 + lane) % 7];
        }
        rows[i] = row;
        input[3*i] = row.value;
        input[3*i+1] = row.delta;
        input[3*i+2] = row.limit;
    }
    Measurements m = {0};
    populate(&m, (SlimeSlice_F32){input, 3 * n}, n);
    for (unsigned pass = 0; pass < PASSES; pass++) {
        filters[cmp](&m, scales[pass]);
        unsigned write = 0;
        for (unsigned i = 0; i < n; i++) {
            Row row = rows[i];
            row.delta = row.value * scales[pass] - row.delta;
            row.value += row.delta;
            if (keep(cmp, row.value, row.limit)) rows[write++] = row;
        }
        n = write;
        check(&m, rows, n, pass);
    }
    slime_measurements_destroy(&m);
    cases++;
}

int main(void) {
    const unsigned edges[] = {0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129,
                              255, 256, 257, 511, 512, 513, 1023, 1024, 1025, 2047, 2048, 2049};
    for (unsigned cmp = 0; cmp < 6; cmp++) {
        for (unsigned lane = 0; lane < 64; lane++) {
            for (unsigned mode = 0; mode < 6; mode++)
                run(cmp, mode == 1 ? CAP : CAP - lane, lane, mode);
            for (unsigned mode = 8; mode <= 10; mode++)
                run(cmp, 512 + lane, lane, mode);
        }
        for (unsigned i = 0; i < sizeof edges / sizeof *edges; i++)
            for (unsigned mode = 6; mode <= 8; mode++) run(cmp, edges[i], 0, mode);
    }
    printf("{\"cases\":%u,\"passes\":%u,\"survivors\":%u,\"negativeZero\":%u,\"positiveZero\":%u,"
           "\"nan\":%u,\"infinite\":%u}\n", cases, cases * PASSES, survivors,
           negative_zero, positive_zero, nans, infinities);
}
`;

assert.equal(process.arch, "arm64");
assert.equal(endianness(), "LE");
const bin = resolve(process.argv[2] ?? "target/release/slime");
const digest = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const compiler = digest(bin);
const dir = mkdtempSync(join(tmpdir(), "slime-projection-"));
const file = name => join(dir, name);
const cpu = process.platform === "darwin" ? "apple-m1" : "generic";
const archive = file("libprojected.a");
writeFileSync(file("projected.slime"), source);
writeFileSync(file("reference.c"), reference);
execFileSync(bin, ["build", file("projected.slime"), "--lib", "--target", "c", "--target-cpu", cpu,
  "--release", "--emit-llvm", "--out", dir], {timeout:60000});
// llvm-link strips local names from the emitted library. A projected helper
// evaluates four groups of 16 lanes per block before replaying the callback.
const ir = readFileSync(file("projected.ll"), "utf8");
const baseline = process.argv[3] === "--baseline";
for (const op of ["ogt", "oge", "olt", "ole", "oeq", "une"]) {
  assert.equal(ir.split(`fcmp ${op} <16 x float>`).length - 1, baseline ? 0 : 4, op);
}
execFileSync(process.env.CC ?? "clang", ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
  "-ffp-contract=off", file("reference.c"), archive, "-lm", "-o", file("reference")], {timeout:60000});
const result = JSON.parse(execFileSync(file("reference"), [], {encoding:"utf8", timeout:60000}));
assert.equal(result.cases, 6 * (64 * 9 + 26 * 3));
assert.equal(result.passes, result.cases * 3);
for (const key of ["negativeZero", "positiveZero", "nan", "infinite"]) assert(result[key] > 0, key);
assert.equal(digest(bin), compiler);
console.log(JSON.stringify({compiler, driver:digest(import.meta.filename), cpu, baseline, archive:digest(archive), ...result}));
