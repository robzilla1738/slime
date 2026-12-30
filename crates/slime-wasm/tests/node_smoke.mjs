import { clockSources, verifyClock } from "./clock_replay.mjs";
import { fixtures, verifyOrders } from "./task_orders.mjs";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { loadSlimeEngine } from "../../../site/engine.mjs";
import { EXAMPLES } from "../../../site/examples.mjs";
import { buildZip } from "../../../site/zip.mjs";

const wasmPath = resolve(
  process.argv[2] ?? "crates/slime-wasm/target/wasm32-unknown-unknown/release/slime_wasm.wasm"
);
const wasmBytes = readFileSync(wasmPath);
const engine = await loadSlimeEngine(wasmBytes);
assert.equal(verifyOrders(engine, fixtures), true);
assert.equal(verifyClock(engine, clockSources), true);

// Same return value and release totals, different automatic cleanup order.
{
  const originalSource = readFileSync(new URL("../../../bench/v06/replay/automatic.slime", import.meta.url), "utf8");
  const fixed = originalSource.replace("n - 3u32", "n - 2u32");
  const prove = source => engine.proveEdit(source, "main", [], 200_000, {
    originalSource, expectValue: "u32:0",
  });
  assert.equal(prove(fixed).verdict, "fixed_for_case");
  const reordered = fixed.replace("rows.len()", "rows.swap(0usize, 1usize)\n    rows.len()");
  const changed = prove(reordered);
  assert.equal(changed.verdict, "inconclusive");
  assert.match(changed.summary, /collection release 1 changed from table #2 to table #3/);
  const saved = readFileSync(new URL("../../../bench/v06/replay/automatic-guard.slime", import.meta.url), "utf8");
  const offline = (source, guard = saved) => engine.runTests(source + "\n" + guard, 200_000);
  assert.equal(offline(fixed).passed, 1);
  assert.equal(offline(originalSource).failed, 1);
  assert.match(offline(reordered).tests[0].error, /collection release 1 changed from table #2 to table #3/);
  assert.match(offline(fixed, saved.replace("t2,t3", "t2,t2")).tests[0].error, /duplicate collection/);
}

// Reversing sibling dispatch changes only the sequence of child releases.
{
  const originalSource = readFileSync(new URL("../../../bench/v06/replay/automatic-tasks.slime", import.meta.url), "utf8");
  const race = originalSource.replace("/ divisor", "/ max(divisor, 1u64)");
  const fixed = race.replace("if ledger.load() == 0u64 { rows.swap(0usize, 1usize) }", "");
  const prove = (source, sims) => engine.proveEdit(source, "settle", [], 200_000, {
    args: ["u64:0"], originalSource, expectValue: "u64:3", sims,
  });
  assert.equal(prove(fixed, 1).verdict, "fixed_for_case");
  assert.equal(prove(race, 0).verdict, "fixed_for_case");
  const changed = prove(race, 1);
  assert.equal(changed.verdict, "inconclusive");
  assert.match(changed.summary, /task order 1: collection release 1 changed from table #2 to table #3/);
}

// 1. Check + Run basic program
const hello = `
pub fn main() -> i32 {
    let mut sum = 0
    for i in 1..=10 {
        sum += i
    }
    sum
}
`;
const chk = engine.check(hello);
assert.equal(chk.ok, true, JSON.stringify(chk));
assert.equal(chk.stats.errors, 0);

const runRes = engine.run(hello, "main", 100_000);
assert.equal(runRes.ok, true, JSON.stringify(runRes));
assert.equal(runRes.value, "55");
assert.equal(runRes.alloc_count, 0);
assert.ok(runRes.steps > 0);

// 2. Exclusivity violation E0404
const badExcl = `
fn swap_pair(mut a: i32, mut b: i32) {
    let t = a
    a = b
    b = t
}
pub fn main() {
    let mut x = 10
    swap_pair(mut x, mut x)
}
`;
const excl = engine.check(badExcl);
assert.equal(excl.ok, false);
assert.ok(
  excl.diagnostics.some((d) => d.code === "E0404"),
  `Expected E0404, got: ${JSON.stringify(excl.diagnostics)}`
);

// 3. Generics + Option/Result + table<T> retain_mut (exercises monomorphization without Instant::now panic!)
const genericsAndTable = `
@copy
pub struct Particle {
    pub x: f32,
    pub life: f32,
}

pub fn pick<T>(flag: bool, a: T, b: T) -> T {
    if flag { a } else { b }
}

pub fn main() -> i32 {
    let mut t = table.<Particle>.with_capacity(4)
    let _ = t.try_insert(Particle { x: 1.0, life: 1.0 })
    let _ = t.try_insert(Particle { x: 2.0, life: 0.0 })
    let _ = t.try_insert(Particle { x: 3.0, life: 2.0 })
    t.retain_mut(|mut p| {
        p.x += 10.0
        p.life > 0.0
    })
    pick.<i32>(t.len() == 2, 42, -1)
}
`;
const tblRun = engine.run(genericsAndTable, "main", 500_000);
assert.equal(tblRun.ok, true, JSON.stringify(tblRun));
assert.equal(tblRun.value, "42");

// 4. Fuel budget trap
const spin = `
pub fn main() -> i32 {
    let mut x = 0
    while true { x = x.wrapping_add(1) }
    x
}
`;
const trapRes = engine.run(spin, "main", 250);
assert.equal(trapRes.ok, false);
assert.ok(trapRes.trap, `Expected trap, got ${JSON.stringify(trapRes)}`);

// 5. MIR inspection
const mirRes = engine.inspectMir(hello);
assert.equal(mirRes.ok, true, JSON.stringify(mirRes));
assert.ok(mirRes.mir.includes("fn main("));
assert.ok(mirRes.stats.blocks >= 1);

// 6. Naga-validated WGSL/MSL/HLSL shaders + pruned columns
const arenaSrc = readFileSync(resolve("examples/02_particle_arena.slime"), "utf8");
const sh = engine.emitShaders(arenaSrc);
assert.equal(sh.ok, true, JSON.stringify(sh));
assert.equal(sh.has_shaders, true);
assert.ok(sh.wgsl.includes("@vertex") && sh.wgsl.includes("@fragment"));
assert.ok(sh.msl.includes("vertex") || sh.msl.includes("fragment"));
assert.ok(sh.hlsl.length > 0);
assert.ok(Array.isArray(sh.pruned_columns));
assert.ok(sh.spirv_bytes > 0);

// 7. Unit tests in VM (including order_policy using Option/Result generics!)
const orderSrc = readFileSync(resolve("packages/order_policy/src/lib.slime"), "utf8");
const testsRes = engine.runTests(orderSrc, 500_000);
assert.equal(testsRes.ok, true, JSON.stringify(testsRes));
assert.equal(testsRes.passed, 3);
assert.equal(testsRes.failed, 0);

// 8. Embedded std library + virtual multi-file import
const stdList = engine.listStd();
assert.ok(stdList.some((m) => m.name === "math"));
assert.ok(stdList.some((m) => m.name === "color"));
const stdMath = engine.readStd("math");
assert.equal(stdMath.ok, true);
const usingStd = `
use std.math.{lerp, clamp01}
pub fn main() -> f32 { lerp(10.0, 20.0, clamp01(0.5)) }
`;
const stdRun = engine.run(usingStd, "main", 200_000);
assert.equal(stdRun.ok, true, JSON.stringify(stdRun));
assert.equal(stdRun.value, "15");

const multiRun = engine.run(
  `use helper.{triple}\npub fn main() -> i32 { triple(14) }`,
  "main",
  100_000,
  { files: { "helper.slime": "pub fn triple(x: i32) -> i32 { x * 3 }" } }
);
assert.equal(multiRun.ok, true, JSON.stringify(multiRun));
assert.equal(multiRun.value, "42");

// 9. Canonical formatter + WASM byte analyzer (inspecting slime_wasm.wasm itself!)
const fmt = engine.format("pub fn   f( x:i32 )->i32{x+1}");
assert.equal(fmt.ok, true);
assert.ok(fmt.formatted.includes("pub fn f(x: i32) -> i32"));

const sizeInfo = engine.inspectWasm(wasmBytes);
assert.equal(sizeInfo.ok, true, JSON.stringify(sizeInfo));
assert.equal(sizeInfo.raw_bytes, wasmBytes.byteLength);
assert.ok(sizeInfo.gzip_bytes > 0 && sizeInfo.gzip_bytes < sizeInfo.raw_bytes);
assert.ok(sizeInfo.sections.length > 0);

// 10. DSP array output returning real PCM samples for WebAudio playback
const synthDsp = `
@no_alloc
pub fn render_tone() -> [f32; 64] {
    let mut out: [f32; 64] = [0.0; 64]
    for i in 0i32..64i32 {
        let t = i.to_f32() / 64.0
        out[i] = sin(t * 6.2831855) * 0.5
    }
    out
}
`;
const dspRun = engine.run(synthDsp, "render_tone", 200_000);
assert.equal(dspRun.ok, true, JSON.stringify(dspRun));
assert.equal(dspRun.alloc_count, 0);
assert.equal(dspRun.value_json.length, 64);
assert.ok(Math.abs(dspRun.value_json[16] - 0.5) < 0.01);

// 11. Security & input validation: deep JSON nesting (25,000 brackets directly on C-ABI), fractional ints, non-finite floats
const { instance: rawInst } = await WebAssembly.instantiate(wasmBytes, {});
const rawDeep = new TextEncoder().encode("[".repeat(25_000) + "]".repeat(25_000));
const deepPtr = rawInst.exports.slime_wasm_alloc(rawDeep.byteLength);
new Uint8Array(rawInst.exports.memory.buffer, deepPtr, rawDeep.byteLength).set(rawDeep);
const deepOk = rawInst.exports.slime_wasm_check(deepPtr, rawDeep.byteLength);
const deepMsg = new TextDecoder().decode(
  new Uint8Array(rawInst.exports.memory.buffer, rawInst.exports.slime_wasm_result_ptr(), rawInst.exports.slime_wasm_result_len())
);
rawInst.exports.slime_wasm_free(deepPtr, rawDeep.byteLength);
assert.equal(deepOk, 0);
assert.match(JSON.parse(deepMsg).error, /depth/);

const deepArgs = engine.run("pub fn main() -> i32 { 1 }", "main", 1000, {
  args: JSON.parse("[" + "[".repeat(70) + "]".repeat(70) + "]"),
});
assert.equal(deepArgs.ok, false);
assert.match(deepArgs.error, /depth/);
assert.equal(engine.check("pub fn main() -> i32 { 1 }").ok, true, "engine stays healthy after deep JSON error");

const fracArg = engine.run("pub fn f(x: i32) -> i32 { x }", "f", 1000, { args: [1.9] });
assert.equal(fracArg.ok, false);
assert.match(fracArg.error, /integer/);

const fracBudget = engine.run("pub fn main() -> i32 { 1 }", "main", 1.9);
assert.equal(fracBudget.ok, false);
assert.match(fracBudget.error, /integer/);

const nanRun = engine.run("pub fn main() -> f32 { 0.0 / 0.0 }", "main", 1000);
assert.equal(nanRun.ok, true);
assert.equal(nanRun.value_json, null);

// 12. v0.4 forall property tests (pass + fail with replay token), columns<T>, @linear, and @workgroup_var compute shader
const forallPass = engine.runTests(
  `test "wrapping add commutes" (forall a: i32, b: i32) { assert a.wrapping_add(b) == b.wrapping_add(a) }`,
  200_000,
  { fuzzCases: 64, seed: 7 }
);
assert.equal(forallPass.ok, true, JSON.stringify(forallPass));
assert.equal(forallPass.tests[0].forall, true);
assert.equal(forallPass.tests[0].cases, 64);

const forallFail = engine.runTests(
  `test "bound" (forall x: u32) { assert x < 5u32 }`,
  200_000
);
assert.equal(forallFail.ok, false, JSON.stringify(forallFail));
assert.match(forallFail.tests[0].replay_token || "", /^slime-replay-v1:/);

const linearBad = engine.check(`
@linear struct Tx { id: i32 }
pub fn bad(ok: bool) -> i32 {
    let tx = Tx { id: 1 }
    if !ok { return -1 }
    let Tx { id } = tx
    id
}
`);
assert.equal(linearBad.ok, false);
assert.ok(linearBad.diagnostics.some((d) => d.code === "E_LINEAR_UNCONSUMED"), JSON.stringify(linearBad));

const computeShader = engine.emitShaders(`
@gpu(compute)
@workgroup_size(64)
fn tiled_scale(
    @builtin(local_invocation_id) lid: vec3u,
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<f32>,
    @storage(read_write) output: gpu_columns<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    let gi = gid.x
    tile[li] = input[gi]
    Gpu.workgroup_barrier()
    output[gi] = tile[li] * 2.0f32
}
`);
assert.equal(computeShader.ok, true, JSON.stringify(computeShader));
assert.ok(computeShader.wgsl.includes("var<workgroup>"), computeShader.wgsl);
assert.ok(computeShader.wgsl.includes("workgroupBarrier()"), computeShader.wgsl);
assert.ok(computeShader.msl.includes("threadgroup"), computeShader.msl);
assert.ok(computeShader.hlsl.includes("groupshared"), computeShader.hlsl);

// 13. Daily-driver showcase: print/println, generic trait method call, non-Copy Vec<T> place indexing,
//     text-keyed Map<String, i32> zero-alloc str lookup, and first-class closure variable.
const dailyDriver = `
trait Greet {
    fn score(self) -> i32
}

struct Person {
    name: String,
    age: i32,
}

impl Greet for Person {
    fn score(self) -> i32 {
        self.age + self.name.len().to_i32()
    }
}

fn measure<T: Greet>(item: T) -> i32 {
    item.score()
}

pub fn main() -> i32 {
    println("Hello, Slime!")
    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people[0usize].age = 31
    print("name=")
    println(people[0usize].name)
    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), measure(people[0usize]))
    let bonus = 6
    let apply_bonus = |x: i32| x + bonus
    let total = match scores.get("alice") {
        .Some(v) => apply_bonus(v),
        .None => 0,
    }
    println(total)
    total
}
`;
const ddRun = engine.run(dailyDriver, "main", 500_000);
assert.equal(ddRun.ok, true, JSON.stringify(ddRun));
assert.equal(ddRun.value, "42");
assert.equal(ddRun.stdout, "Hello, Slime!\nname=alice\n42\n");
assert.deepEqual(ddRun.diagnostics, []);

// 14. T26 Phase A: in-browser .slimerun rewind trace, last-write provenance, and proveEdit verdicts
const brokenCheckout = `
@copy
pub struct CheckoutState {
    pub stock: i32,
    pub reserved: i32,
}
pub fn main() -> i32 {
    let mut state = CheckoutState { stock: 10, reserved: 0 }
    let qty = 4
    state.stock = state.stock - qty
    state.reserved = state.reserved + qty
    state.stock = state.stock - (qty * 2)
    assert state.stock >= 0, "oversold inventory"
    state.stock
}
`;
const fixedCheckout = brokenCheckout.replace("    state.stock = state.stock - (qty * 2)\n", "");
const divergedCheckout = `
pub fn main() -> i32 uses { Clock } {
    let _t = Clock.delta_secs()
    6
}
`;
const trace = engine.recordTrace(brokenCheckout, "main", 200_000, { target: ".stock" });
assert.equal(trace.ok, false);
assert.ok(trace.crash_step > 0 && trace.events.length === trace.crash_step);
assert.equal(trace.last_write?.new_value, "-2");
const proofOptions = { target: ".stock", originalSource: brokenCheckout, expectValue: "i32:6" };
const proveCheckout = (source, opts = {}) => engine.proveEdit(source, "main", trace.caps, 200_000, { ...proofOptions, ...opts });
const pStill = proveCheckout(brokenCheckout);
assert.equal(pStill.verdict, "still_broken", JSON.stringify(pStill));
const pFixed = proveCheckout(fixedCheckout);
assert.equal(pFixed.verdict, "fixed_for_case", JSON.stringify(pFixed));
assert.equal(pFixed.ok, true);
assert.equal(pFixed.value, "6");
const pDiv = proveCheckout(divergedCheckout);
assert.equal(pDiv.verdict, "diverged", JSON.stringify(pDiv));
const unchecked = proveCheckout(fixedCheckout, { expectValue: undefined });
assert.equal(unchecked.verdict, "no_longer_traps");
assert.equal(unchecked.ok, false);
assert.equal(proveCheckout("pub fn main() -> i32 { 999 }").verdict, "still_broken");
assert.equal(proveCheckout("pub fn main() -> u32 { 6u32 }").verdict, "diverged");
assert.equal(proveCheckout("pub fn main() -> i32 { println(6)\n 6 }").verdict, "diverged");
assert.equal(proveCheckout(fixedCheckout, { originalSource: fixedCheckout }).verdict, "inconclusive");
assert.equal(proveCheckout(fixedCheckout, { originalSource: undefined }).verdict, "inconclusive");
assert.equal(proveCheckout(fixedCheckout, { expectValue: "u32:6" }).verdict, "inconclusive");
const aliasTrace = engine.recordTrace(`
fn update(mut xs: [u32]) {
    for i in 0usize..2usize { xs[i] += 1u32 }
}
pub fn main() -> u32 {
    let mut values = [2u32, 5u32, 8u32]
    update(mut values[1usize..3usize])
    values[1usize] -= 10u32
    values[1usize]
}
`, "main", 200_000, { target: "values[1]" });
assert.equal(aliasTrace.last_write?.func, "update", JSON.stringify(aliasTrace));
assert.equal(aliasTrace.last_write.old_value, "5");
assert.equal(aliasTrace.last_write.new_value, "6");
assert.equal(aliasTrace.last_write.before, "u32:5");
assert.equal(aliasTrace.last_write.after, "u32:6");
assert.notEqual(aliasTrace.last_write.frame, aliasTrace.last_write.owner_frame);
assert.equal(proveCheckout("pub fn main() -> i32 { let _x = Secret.new(6)\n6 }").verdict, "inconclusive");
assert.equal(engine.proveEdit(fixedCheckout, "main", [{}], 200_000, proofOptions).verdict, "inconclusive");

// 15. T26b: Edition::V05 default (interpolation, fmt_into, view structs, Owned.parse, Map views, comptime) + Edition::V04 opt-out + all site presets
const edCheck = `
pub fn main() -> i32 {
    let x = 3.14159f64
    println("pi={x:.2}")
    if "pi={x:.2}" == "pi=3.14" { 1 } else { 0 }
}
`;
const ed05 = engine.run(edCheck, "main", 200_000);
assert.equal(ed05.ok, true, JSON.stringify(ed05));
assert.equal(ed05.value, "1");
assert.equal(ed05.stdout, "pi=3.14\n");

const ed04 = engine.run(edCheck, "main", 200_000, { edition: "0.4" });
assert.equal(ed04.ok, true, JSON.stringify(ed04));
assert.equal(ed04.value, "0");
assert.equal(ed04.stdout, "pi={x:.2}\n");

assert.equal(EXAMPLES[0].id, "slimerun_rewind", "Rewind & Prove must remain default landing example");
const v05Ids = ["interp_fmt_v05", "views_owned_v05", "map_views_v05", "comptime_codec_v05"];
for (const id of v05Ids) {
  const ex = EXAMPLES.find((e) => e.id === id);
  assert.ok(ex, `Missing v0.5 preset: ${id}`);
  const exChk = engine.check(ex.source, { edition: ex.edition ?? "0.5" });
  assert.equal(exChk.ok, true, `Preset ${id} failed check: ${JSON.stringify(exChk)}`);
  const exRun = engine.run(ex.source, ex.entry, 500_000, { edition: ex.edition ?? "0.5" });
  assert.equal(exRun.ok, true, `Preset ${id} failed run: ${JSON.stringify(exRun)}`);
  const exTests = engine.runTests(ex.source, 500_000, { edition: ex.edition ?? "0.5" });
  assert.equal(exTests.ok, true, `Preset ${id} failed tests: ${JSON.stringify(exTests)}`);
  assert.ok(exTests.passed >= 1, `Preset ${id} should have >= 1 passing test`);
}

// 16. Y01: Shared error catalog explain() + locked project export() + zero-dep ZIP builder
const expList = engine.explain("--list");
assert.equal(expList.schema_version, 1);
assert.ok(expList.errors.length >= 149, `expected >= 149 error codes, got ${expList.errors.length}`);
const exp404 = engine.explain("E0404");
assert.equal(exp404.kind, "error");
assert.equal(exp404.code, "E0404");
assert.ok(exp404.fix && exp404.failing && exp404.fixed);
assert.equal(engine.explain("NO_SUCH_CODE").ok, false);

const exported = engine.exportProject({
  name: "browser_demo",
  version: "0.1.0",
  edition: "0.5",
  entry: "main.slime",
  source: 'pub fn main() -> i32 { 42 }\ntest "ok" { assert main() == 42 }\n',
  input_files: { "inputs/sample.json": '{"expected":42}\n' },
});
assert.equal(exported.ok, true, JSON.stringify(exported));
assert.ok(exported.sha256.length === 64);
assert.ok(exported.files["slime.toml"] && exported.files["slime.lock"] && exported.files["inputs/sample.json"]);
assert.ok(exported.lock_toml.includes(`source = "sha256:${exported.sha256}"`));
const zip = buildZip(exported.files);
assert.equal(zip[0], 0x50);
assert.equal(zip[1], 0x4b);
assert.equal(zip[2], 0x03);
assert.equal(zip[3], 0x04);

console.log(
  `PASS slime_wasm.wasm (${sizeInfo.raw_bytes} B raw / ${sizeInfo.gzip_bytes} B gz-9): engine checks and automatic release order passed.`
);
