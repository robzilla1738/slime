// Compare the editor's projected outline with full LSP documents on the wire.
import assert from "node:assert/strict";
import {spawnSync} from "node:child_process";
import {mkdtempSync, readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {pathToFileURL} from "node:url";
import {digest, materialize} from "../f100/fixture.mjs";
import {trace} from "../f100/trace.mjs";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const compiler = digest(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-line-outline-"));
const [base,,comment,fault,repair] = trace(1000);
const leaf = "carrier_1/src/lib.slime";
materialize(root, base.files);
const uri = pathToFileURL(join(root,leaf)).href;
const source = step => step.files.get(leaf);
const broken = source(comment).replace("gross + 32\n","true\n");
const texts = [source(base),source(comment),source(comment),source(fault),source(repair),broken,source(repair),source(base)];

function frame(message) {
  const json = JSON.stringify({jsonrpc:"2.0",...message});
  return "Content-Length: " + Buffer.byteLength(json) + "\r\n\r\n" + json;
}

function session(lines) {
  const input = [
    {id:0,method:"initialize",params:{rootUri:pathToFileURL(root).href,
      capabilities:{},initializationOptions:{slimeSingleBuffer:true}}},
    {method:"initialized",params:{}},
    ...texts.map((text,i)=>({id:i+1,method:"slime/checkBuffer",params:{
      textDocument:{uri,version:i+1,text},...(lines?{symbolFormat:"lines"}:{}),
    }})),
    {id:texts.length+1,method:"shutdown"},
    {method:"exit"},
  ].map(frame).join("");
  const run = spawnSync(bin,["lsp"],{cwd:root,input,timeout:60000,maxBuffer:8<<20,
    env:{...process.env,SLIME_CACHE_DIR:root+(lines?"-lines":"-full")}});
  if (run.error) throw run.error;
  assert.equal(run.status,0,run.stderr.toString());
  let data = run.stdout;
  const reports = [];
  for (let id=0;id<=texts.length+1;id++) {
    const end = data.indexOf("\r\n\r\n");
    assert(end>0);
    const header = data.toString("ascii",0,end);
    const size = Number(header.match(/^Content-Length: (\d+)$/i)?.[1]);
    assert(size>0 && end+4+size<=data.length,header);
    const bytes = end+4+size;
    const reply = JSON.parse(data.toString("utf8",end+4,bytes));
    data = data.subarray(bytes);
    assert.equal(reply.id,id);
    assert.equal(reply.error,undefined);
    if (id>0 && id<=texts.length) reports.push({bytes,result:reply.result});
  }
  assert.equal(data.length,0);
  return reports;
}

const full = session(false);
const lines = session(true);
const checks = full.map(({result,bytes},i)=>{
  const {symbols,...fields} = result;
  assert.equal(fields.uri,uri);
  assert.equal(fields.version,i+1);
  assert.equal(fields.reused,i!==0);
  assert.deepEqual(fields.diagnostics.map(d=>d.code),texts[i]===broken?["E0301"]:[]);
  assert.equal(symbols.length,504);
  const expected = symbols.map(s=>[s.name,s.kind,s.selectionRange.start.line]);
  assert.deepEqual(lines[i].result,{...fields,symbols:expected});
  assert(lines[i].bytes<bytes);
  return {version:i+1,source:digest(texts[i]),symbols:expected.length,diagnostics:fields.diagnostics.length,
    full:bytes,lines:lines[i].bytes};
});
assert.equal(digest(readFileSync(bin)),compiler);
const total = key => checks.reduce((sum,row)=>sum+row[key],0);
console.log(JSON.stringify({compiler,driver:digest(readFileSync(import.meta.filename)),
  full:total("full"),lines:total("lines"),checks}));
