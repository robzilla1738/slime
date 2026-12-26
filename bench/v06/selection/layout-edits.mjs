// Keep the original selection corpus and diagnostics intact. Observe exported
// values independently through C and Rust across changing public layouts.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, utimesSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {dirname, join, resolve} from "node:path";
import {edits} from "./edits.mjs";
import {createLayoutCustomer, layoutExpected, layoutSource} from "./layout-customer.mjs";
import {createRustCustomer} from "./rust-customer.mjs";

const [executable, rounds="25", from="0"] = process.argv.slice(2);
const count = Number(rounds), start = Number(from);
assert(executable && Number.isSafeInteger(count) && count > 0 && Number.isSafeInteger(start) && start >= 0);
const bin = resolve(executable);
const root = mkdtempSync(join(tmpdir(),"slime-layout-"));
const cwd = join(root,"source"), live = join(root,"live");
const pending = join(live,".slime-native","pending");
const hash = data => createHash("sha256").update(data).digest("hex");
const digest = path => hash(readFileSync(path));
const compiler = digest(bin);
const emit = value => console.log(JSON.stringify(value));
const main = "src/lib.slime";
const probes = `
pub fn zone_code() -> u8 { let bytes = embed("zone.bin")
    bytes[0usize] }
pub fn quoted_price() -> i32 { price(7) }
pub fn schema_width() -> i32 {
    let mut width = 0i32
    comptime for field in Parcel.fields { width += 1i32 }
    width
}
`;

function execute(program, args, cache, status=0) {
  const result = spawnSync(program,args,{cwd,encoding:"utf8",timeout:60000,
    env:{...process.env,SLIME_CACHE_DIR:cache}});
  if (result.error) throw result.error;
  assert.equal(result.status,status,JSON.stringify([args,result.stdout,result.stderr]));
  return result.stdout || result.stderr;
}

const c = createLayoutCustomer(root,execute);
const rust = createRustCustomer(root,execute);
const files = out => ["shop.h","libshop.a","libshop.o","shop.slime-native.json"].map(name=>digest(join(out,name)));
const args = ["build",".","--target","c","--lib","--offline","--release","--json"];
function build(out, reuse, status=0) {
  return execute(bin,[...args,...(reuse ? ["--reuse"] : []),"-o",out],out+"-cache",status);
}

function publication(out, json) {
  const contents = files(out);
  const receipt = JSON.parse(readFileSync(join(out,"shop.slime-native.json"),"utf8"));
  const header = receipt.artifacts.find(item=>item.name==="shop.h");
  assert.equal(header.sha256,contents[0]);
  assert.equal(json.c_header_sha256,contents[0]);
  return contents;
}

const stops = new Set(["asset during failure","callback body","consumer repair","same version reroute","empty suite"]);
function interrupt() {
  const before = files(live);
  const mode = statSync(live).mode & 0o777;
  chmodSync(live,0o555);
  try {
    assert.match(build(live,true,1),/cannot publish native library/);
  } finally {
    chmodSync(live,mode);
  }
  assert(existsSync(pending));
  assert.deepEqual(files(live),before);
}

emit({compiler,platform:process.platform,arch:process.arch,start,count,
  driver:digest(import.meta.filename),fixture:digest(new URL("./edits.mjs",import.meta.url)),
  layoutDriver:digest(new URL("./layout-customer.mjs",import.meta.url)),
  rustDriver:digest(new URL("./rust-customer.mjs",import.meta.url)),
  c:c.sourceHash,rust:rust.sourceHash});
const headers = new Map();
let index=0, valid=0, rejected=0, interrupted=0, hits=0, seed=start, layout=0;
for (const edit of edits(start,count)) {
  if (edit.kind==="new order") seed++;
  if (edit.path===main) layout=(layout+1)%3;
  const text = edit.files[main] + probes + layoutSource(layout);
  for (const name of edit.path ? [edit.path] : Object.keys(edit.files)) {
    const path = join(cwd,name);
    mkdirSync(dirname(path),{recursive:true});
    writeFileSync(path,name===main ? text : edit.files[name]);
    utimesSync(path,1700000000,1700000000);
  }
  const clean = join(root,"clean-"+index);
  const row = {index:index++,kind:edit.kind,revision:hash(JSON.stringify(edit.files)),layout,source:hash(text)};
  if (edit.failures===null) {
    const before = files(live);
    const diagnostics = out => JSON.parse(build(out,out===live,1).trim().replace(/^error: /,""));
    const expected = diagnostics(clean);
    assert(Array.isArray(expected) && expected.length);
    assert.deepEqual(diagnostics(live),expected);
    assert.deepEqual(files(live),before);
    assert(!existsSync(pending));
    emit({...row,errors:expected.map(d=>d.code),diagnostics:hash(JSON.stringify(expected))});
    rejected++;
    continue;
  }

  const fresh = publication(clean,JSON.parse(build(clean,false)));
  const stop = stops.has(edit.kind);
  if (stop) {
    interrupt();
    interrupted++;
  }
  const warm = JSON.parse(build(live,true));
  const decision = warm.native_reuse;
  assert(["hit","miss"].includes(decision));
  if (decision==="hit") hits++;
  assert(!existsSync(pending));
  assert.deepEqual(publication(live,warm),fresh);
  const [header,archive] = fresh;
  // Select the retained client by the published header, never by edit kind.
  if (!headers.has(header)) {
    assert(![...headers.values()].includes(layout),"header drifted for an unchanged interface");
    headers.set(header,layout);
  }
  const selected = headers.get(header);
  assert.equal(selected,layout,"stale C interface");
  const delta = edit.kind==="same version reroute" ? 7 : Number(edit.failures.includes("bill"));
  const expected = [1008+seed+delta,2+Number(edit.failures.includes("schema")),layoutExpected(layout),edit.files["zone.bin"].charCodeAt(0)];
  const results = {
    cleanC:c.observe(clean,layout,false,clean+"-cache"),
    cleanRust:rust.observe(clean,layout,false,clean+"-cache"),
    liveC:c.observe(live,selected,true,live+"-cache"),
    liveRust:rust.observe(live,selected,true,live+"-cache"),
  };
  for (const [client,values] of Object.entries(results)) {
    assert.deepEqual(values,expected,edit.kind+" "+client);
  }
  const repeat = JSON.parse(build(live,true));
  assert.equal(repeat.native_reuse,"hit");
  assert.deepEqual(publication(live,repeat),fresh);
  emit({...row,header,archive,decision,stop,...results});
  valid++;
}
assert.equal(index,count+1);
assert.equal(digest(bin),compiler);
emit({valid,rejected,interrupted,hits,c:c.objects(),rust:rust.objects()});
