// A single resident LSP must behave like a fresh editor on every request.
import assert from "node:assert/strict";
import {fork} from "node:child_process";
import {createHash} from "node:crypto";
import {once} from "node:events";
import {mkdirSync,mkdtempSync,readFileSync,renameSync,utimesSync,writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import test from "node:test";

const hash = value => createHash("sha256").update(value).digest("hex");

async function start(t,root,execArgv = []) {
  const server = fork(join(import.meta.dirname,"server.mjs"),[root],{execArgv});
  const closed = once(server,"exit");
  async function close() {
    server.kill();
    await closed;
  }
  t.after(close);
  const checks = [];
  server.on("message", event => { if (event.lsp) checks.push(event.lsp); });
  const {url} = await Promise.race([
    once(server,"message").then(([message]) => message),
    closed.then(() => { throw Error("Editor exited before listening"); }),
  ]);
  const origin = new URL(url).origin;
  async function post(route, payload, status = 200) {
    const response = await fetch(new URL(route,url), {
      method:"POST", headers:{"content-type":"application/json",origin},
      body:JSON.stringify(payload), signal:AbortSignal.timeout(12000),
    });
    const result = await response.json();
    assert.equal(response.status,status,JSON.stringify(result.error));
    return result;
  }
  const {paths} = await post("/project",{});
  async function check(text, file = "src/lib.slime") {
    const {version,diagnostics,symbols} = await post("/check",{id:paths.indexOf(file),text});
    assert.equal(version,hash(text));
    return {diagnostics,symbols};
  }
  return {check,checks,close,paths,post};
}

test("save with check versions CRLF bytes separately from the LF report and rejects stale writes", {timeout:30000}, async t => {
  const root = mkdtempSync(join(tmpdir(),"slime-editor-save-"));
  const entry = "src/lib.slime", path = join(root,entry);
  const source = "// price\npub fn quote() -> i32 { 1234 }\n";
  const bytes = text => Buffer.from(text.replaceAll("\n","\r\n"));
  mkdirSync(join(root,"src"));
  writeFileSync(join(root,"slime.toml"),'[package]\nname = "shop"\nedition = "2026"\n');
  writeFileSync(path,bytes(source));

  const {check,checks,paths,post} = await start(t,root);
  const id = paths.indexOf(entry);
  const initial = await post("/open",{id});
  assert.deepEqual(initial,{text:source,version:hash(bytes(source)),crlf:true});
  const clean = await check(source);
  assert.deepEqual(clean.diagnostics,[]);
  assert.deepEqual(clean.symbols.map(s=>s.name),["quote"]);

  async function save(version,text,codes) {
    const saved = await post("/save",{id,version,text,check:true});
    assert.deepEqual(readFileSync(path),bytes(text));
    assert.equal(saved.version,hash(bytes(text)));
    const {report} = saved;
    assert.equal(report.version,hash(text));
    assert.equal(report.reused,true);
    assert.ok(Number.isFinite(report.milliseconds) && report.milliseconds >= 0);
    assert.deepEqual(report.symbols,clean.symbols);
    assert.deepEqual(report.diagnostics.map(d=>d.code),codes);
    return saved.version;
  }

  const broken = source.replace("1234","true");
  const version = await save(initial.version,broken,["E0301"]);
  const repaired = source.replace("1234","5678");
  const stale = await post("/save",{id,version:initial.version,text:repaired,check:true},409);
  assert.equal(stale.report,undefined);
  assert.deepEqual(readFileSync(path),bytes(broken));
  await save(version,repaired,[]);
  assert.deepEqual(checks.map(c=>c.version),[1,2,3]);
});

test("buffer checks follow disk dependencies, isolate overlays and restart after exit", {timeout:30000}, async t => {
  const root = mkdtempSync(join(tmpdir(),"slime-editor-check-"));
  const app = join(root,"app"), dep = join(root,"rates");
  for (const path of [app,dep]) mkdirSync(join(path,"src"),{recursive:true});
  const manifest = '[package]\nname = "app"\nedition = "2026"\n[dependencies]\nrates = {path = "../rates"}\n';
  const source = 'use rates.{base}\npub fn quote() -> i32 { base() }\n';
  const provider = join(dep,"src/lib.slime");
  const valid = 'pub fn base() -> i32 { 7 }\n';
  writeFileSync(join(app,"slime.toml"),manifest);
  writeFileSync(join(app,"src/lib.slime"),source);
  writeFileSync(join(app,"src/other.slime"),"pub fn other() -> bool { true }\n");
  writeFileSync(join(dep,"slime.toml"),'[package]\nname = "rates"\nedition = "2026"\n');
  writeFileSync(provider,valid);
  const stamp = 1700000000;
  utimesSync(provider,stamp,stamp);

  const {check,checks} = await start(t,app);
  const first = await check(source);
  const overlay = "// ☀️ 🦀\n" + source;
  const unsaved = await check(overlay);
  assert.deepEqual(first.diagnostics,[]);
  assert.deepEqual(unsaved.diagnostics,[]);
  const invalid = overlay.replace("base()", "true");
  const wrong = await check(invalid);
  assert.deepEqual(wrong.diagnostics.map(d=>d.code),["E0301"]);
  const repeated = await Promise.all([check(overlay),check(invalid),check(source),check(overlay)]);
  assert.deepEqual(repeated,[unsaved,wrong,first,unsaved]);
  assert.deepEqual(checks.map(c=>c.version),[1,2,3,4,5,6,7]);
  assert.equal(new Set(checks.map(c=>c.pid)).size,1);
  assert.equal(readFileSync(join(app,"src/lib.slime"),"utf8"),source);

  // Identical file length and mtime cannot substitute for byte verification.
  writeFileSync(provider,valid.replace("base","cost"));
  utimesSync(provider,stamp,stamp);
  const changed = await check(overlay);
  assert.notDeepEqual(changed.diagnostics,unsaved.diagnostics);
  assert.deepEqual(changed,await (await start(t,app)).check(overlay));
  writeFileSync(provider+".tmp",valid);
  renameSync(provider+".tmp",provider);
  assert.deepEqual(await check(overlay),unsaved);
  assert.equal(checks[0].pid,checks.at(-1).pid);

  writeFileSync(provider,"pub fn base() -> bool { true }\n");
  assert.deepEqual((await check(source)).diagnostics.map(d=>d.code),["E0301"]);
  writeFileSync(provider,valid);
  writeFileSync(join(app,"src/lib.slime"),"pub fn broken(\n");
  assert.deepEqual(await check(source),first);
  assert.equal(readFileSync(join(app,"src/lib.slime"),"utf8"),"pub fn broken(\n");
  writeFileSync(join(app,"src/lib.slime"),source);

  const other = await check("pub fn unsaved() -> bool { true }\n","src/other.slime");
  assert.deepEqual(other.diagnostics,[]);
  assert.equal(other.symbols[0].name,"unsaved");
  assert.equal(checks.at(-1).version,1);
  assert.deepEqual(await check(source),first);
  assert.equal(checks.at(-1).version,1);
  const pid = checks.at(-1).pid;
  process.kill(pid,"SIGKILL");
  await new Promise(resolve=>setTimeout(resolve,100));
  assert.deepEqual(await check(overlay),unsaved);
  assert.notEqual(checks.at(-1).pid,pid);
});

test("resident package diagnostics and outline match cold checks across cache inputs", {timeout:60000}, async t => {
  const root = mkdtempSync(join(tmpdir(),"slime-buffer-cache-"));
  const app = join(root,"app"), rates = join(root,"rates");
  for (const path of [app,rates]) mkdirSync(join(path,"src"),{recursive:true});
  const entry = "src/lib.slime", secondary = "src/fees.slime";
  const source = `use rates.{base}
pub mod fees
fn offset() -> i32 { 1111 }
pub fn quote() -> i32 { base() }
pub fn extra() -> i32 { fees.fee() + offset() }
`;
  const fees = "pub fn fee() -> i32 { 1234 }\n";
  const manifest = '[package]\nname = "rates"\nedition = "2026"\n[lib]\npath = "src/one.slime"\n';
  const provider = "pub fn base() -> i32 { 7777 }\n";
  const write = (file,text) => {
    writeFileSync(file,text);
    utimesSync(file,1700000000,1700000000);
  };
  write(join(app,"slime.toml"),'[package]\nname = "app"\nedition = "2026"\n[dependencies]\nrates = "../rates"\n');
  write(join(app,entry),source);
  write(join(app,secondary),fees);
  write(join(rates,"slime.toml"),manifest);
  write(join(rates,"src/one.slime"),provider);
  write(join(rates,"src/two.slime"),"pub fn base() -> bool { true }\n");

  const live = await start(t,app);
  async function compare(text, codes = [], file = entry) {
    const actual = await live.check(text,file);
    const cold = await start(t,app);
    try {
      assert.deepEqual(actual,await cold.check(text,file));
    } finally {
      await cold.close();
    }
    assert.deepEqual(actual.diagnostics.map(d=>d.code),codes);
    return actual;
  }
  const initial = await compare(source);
  const prefix = "// 🦀 été\n// rates\n";
  const shifted = await compare(prefix + source);
  assert.deepEqual(shifted.symbols,initial.symbols.map(s=>({...s,line:s.line+2})));
  const broken = source.replace("1111","true");
  const fault = await compare(prefix + broken,["E0301"]);
  const plain = await compare(broken,["E0301"]);
  assert.equal(fault.diagnostics[0].range.start.line,plain.diagnostics[0].range.start.line+2);
  assert.deepEqual(await compare(source.replace("1111","2222")),initial);

  // The submitted text stays identical to disk across all dependency edits.
  assert.deepEqual(await compare(source),initial);
  write(join(rates,"slime.toml"),manifest.replace("one","two"));
  const changed = await compare(source,["E0301"]);
  assert.equal(changed.diagnostics[0].range.start.line,3);
  write(join(rates,"slime.toml"),manifest);
  assert.deepEqual(await compare(source),initial);
  write(join(rates,"src/one.slime"),provider.replace("7777","true"));
  const external = await compare(source,["E0301"]);
  assert.match(external.diagnostics[0].message,/rates\/src\/one\.slime:1/);
  write(join(rates,"src/one.slime"),provider.replace("7777","8888"));
  assert.deepEqual(await compare(source),initial);

  const embedded = source + 'pub fn size() -> usize { let bytes = embed("fees.bin")\n    bytes.len() }\n';
  await compare(embedded,["E0333"]);
  write(join(app,"fees.bin"),"A1");
  const loaded = await compare(embedded);
  write(join(app,"fees.bin"),"B2");
  assert.deepEqual(await compare(embedded),loaded);
  assert.equal(new Set(live.checks.map(c=>c.pid)).size,1);

  const module = await compare(prefix + fees,[],secondary);
  assert.equal(module.symbols[0].line,2);
  const wrong = await compare(prefix + fees.replace("1234","true"),["E0301"],secondary);
  assert.equal(wrong.diagnostics[0].range.start.line,2);
  assert.equal(readFileSync(join(app,secondary),"utf8"),fees);
  assert.deepEqual(await compare(source),initial);
  assert.equal(readFileSync(join(app,entry),"utf8"),source);
});

test("a failed post-save check returns the committed version and the next request recovers", async t => {
  const root = mkdtempSync(join(tmpdir(),"slime-editor-exit-"));
  mkdirSync(join(root,"src"));
  const path = join(root,"src/lib.slime");
  const source = "pub fn quote() -> i32 { 1 }\n";
  writeFileSync(join(root,"slime.toml"),'[package]\nname = "shop"\n');
  writeFileSync(path,source);
  // Exit the first language server before it can send the initialize response.
  const exitOnce = `
    import child from "node:child_process";
    import {syncBuiltinESMExports} from "node:module";
    const spawn = child.spawn;
    child.spawn = (...args) => {
      child.spawn = spawn;
      syncBuiltinESMExports();
      return spawn(process.execPath,["-e","process.exit(1)"]);
    };
    syncBuiltinESMExports();
  `;
  const {post} = await start(t,root,["--import","data:text/javascript,"+encodeURIComponent(exitOnce)]);
  const text = source.replace("1","2");
  const saved = await post("/save",{id:0,version:hash(source),text,check:true});
  assert.match(saved.checkError,/check/i);
  assert.equal(saved.report,undefined);
  assert.equal(saved.version,hash(text));
  assert.equal(readFileSync(path,"utf8"),text);
  const restored = await post("/save",{id:0,version:saved.version,text:source,check:true});
  assert.equal(restored.version,hash(source));
  assert.deepEqual(restored.report.diagnostics,[]);
  assert.equal(readFileSync(path,"utf8"),source);
});
