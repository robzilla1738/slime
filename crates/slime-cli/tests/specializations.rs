//! Measure the shipped binary directly, independently of the compiler's linker map.
use std::{fs, process::Command};

#[test]
fn specialization_costs_follow_reuse_reachability_and_linked_bodies() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let temp = std::env::temp_dir().join(format!("slime-costs-{}", std::process::id()));
    fs::create_dir(&temp).expect("create output directory");
    fs::write(
        temp.join("generic.slime"),
        r#"
fn first<T: Ord>(x: T, y: T) -> T { if x < y { x } else { y } }
fn hidden(x: i32) -> i32 { first(x, 1i32) }
@export
pub fn lower(x: u32, y: u32) -> u32 { first(first(x, y), 7u32) }
@export
pub fn wide(x: u64, y: u64) -> u64 { first(x, y) }
"#,
    )
    .expect("write generic fixture");
    let out = Command::new("node")
        .current_dir(&temp)
        .env("SLIME",env!("CARGO_BIN_EXE_slime"))
        .env("PARSER",root.join("packages/stream_parser"))
        .args(["--input-type=module","-e",r#"
import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import assert from 'node:assert/strict';
function build(input, dir, ...flags) {
  return execFileSync(process.env.SLIME, ['build',input,'--lib','--target','web','--release','--out',dir,...flags]);
}
const costs = JSON.parse(build('generic.slime','g','--json','--emit-llvm')).specializations;
assert.equal(costs.length, 3);
assert.deepEqual(costs.map(c=>c.type_arguments[0]).sort(), ['i32','u32','u64']);
const ir = readFileSync('g/generic.ll','utf8');
for(const c of costs) {
  assert.equal(c.template,'first');
  assert.ok(c.lowering_ns >= 0);
  assert.equal(c.emitted, c.type_arguments[0] !== 'i32');
  if (!c.emitted) {
    assert.equal(c.emission_ns,0);
    assert.equal(c.ir_bytes,0);
    assert.equal(c.linked_body_bytes,null);
    continue;
  }
  const body = ir.split('\n\n').find(b => b.startsWith('define ') && b.split('\n')[0].includes('@'+c.symbol+'('));
  assert.ok(body);
  assert.equal(c.ir_bytes, Buffer.byteLength(body+'\n\n'));
}
const parser = JSON.parse(build(process.env.PARSER,'p','--locked','--json'));
build(process.env.PARSER,'plain','--locked');
const wasm = readFileSync('p/scan.wasm');
assert.deepEqual(wasm,readFileSync('plain/scan.wasm'));
assert.equal(WebAssembly.Module.customSections(new WebAssembly.Module(wasm),'name').length,0);
let i = 8;
function leb() {
  let n=0, shift=0;
  for(;;) {
    const b=wasm[i++];
    n |= (b & 127) << shift;
    if (!(b & 128)) return n;
    shift+=7;
  }
}
const bodies=[];
while (i<wasm.length) {
  const id=wasm[i++], size=leb(), end=i+size;
  if (id===10) {
    for(let n=leb(); n; --n) {
      const begin=i, len=leb();
      i+=len;
      bodies.push(i-begin);
    }
    assert.equal(i,end);
  }
  i=end;
}
const linked=parser.specializations.filter(c=>c.linked_body_bytes!==null);
assert.ok(linked.length>0);
for(const c of linked) {
  const index=bodies.indexOf(c.linked_body_bytes);
  assert.ok(index>=0,JSON.stringify(c));
  bodies.splice(index,1);
}
"#]).output().expect("execute profiler assertions");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
