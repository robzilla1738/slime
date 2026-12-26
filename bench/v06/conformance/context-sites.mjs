// Compare the positions agents receive with full compiler labels and source bytes.
import assert from "node:assert/strict";
import {execFileSync, spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const root = mkdtempSync(join(tmpdir(), "slime-context-"));
const file = join(root, 'mail "out".slime');
const source = Buffer.from(`// 🍵
fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn apply<U>(f: fn(Chan<U>, U) -> bool, ch: Chan<U>, value: U) -> bool { f(ch, value) }
fn run(ch: Chan<str>, x: str) -> bool { apply(publish, ch, x) }
`.replaceAll("\n", "\r\n"));
writeFileSync(file, source);
const check = spawnSync(bin, ["check", file, "--json"], {encoding:"utf8"});
assert.equal(check.status, 1);
const [error] = JSON.parse(check.stdout);
assert.equal(error.code, "E0425");
const budgets = [3, 40, 100, 256, 2000];
const requests = budgets.map((tokens, id) => JSON.stringify({
  jsonrpc:"2.0", id, method:"tools/call",
  params:{name:"slime_context", arguments:{target:"run",path:file,tokens}},
}));
const replies = execFileSync(bin, ["mcp"], {input:requests.join("\n")+"\n",encoding:"utf8"})
  .trim().split("\n").map(line => JSON.parse(line));
assert.equal(replies.length, budgets.length);
const context = tokens => JSON.parse(execFileSync(bin, ["context","run","--path",file,
  "--tokens",String(tokens),"--json"]));
for (const [id, budget] of budgets.entries()) {
  const report = context(budget);
  assert.equal(replies[id].id, id);
  assert.deepEqual(JSON.parse(replies[id].result.content[0].text), report);
  assert(report.estimated_tokens <= budget);
  if (budget < 100) assert(report.truncated);
  for (const [i, site] of report.diagnostic_sites.entries()) {
    const {span, style, message} = error.labels[i];
    assert.equal(site.diagnostic, 0);
    assert.match(report.diagnostics[site.diagnostic], /^E0425:/);
    assert.deepEqual(site, {diagnostic:0, style, message, file, line:span.start_line,
      column:span.start_col, start_byte:span.start_byte, end_byte:span.end_byte,
      excerpt:source.subarray(span.start_byte,span.end_byte).toString()});
  }
}
const full = context(2000);
assert.deepEqual(full.diagnostic_sites.map(s => s.excerpt), ["publish","ch.send(x)"]);
const example = join(root,"owned.slime");
writeFileSync(example,full.snippet);
assert.deepEqual(JSON.parse(execFileSync(bin, ["check",example,"--json"])), []);
writeFileSync(file,source.toString().replaceAll("Chan<str>", "Chan<i32>").replace("x: str", "x: i32"));
const repaired = context(2000);
assert.deepEqual(repaired.diagnostics, []);
assert.deepEqual(repaired.diagnostic_sites, []);
console.log(JSON.stringify({compiler:createHash("sha256").update(readFileSync(bin)).digest("hex"),
  budgets, sites:full.diagnostic_sites.length, repaired:true}));
