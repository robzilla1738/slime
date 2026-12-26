// The F100 workload is a connected graph of freight tariffs, carrier quotes
// and a customer. Each route is a separately priced eight-leg journey.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

export const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const series = count => Array.from({ length: count }, (_, i) => i);
const carrier = n => `carrier_${n % 18}`;
const band = n => Math.floor(n / 25);
const mass = n => 3 + (n * 47) % 193;
const root = "src/lib.slime";
const rates = "rates/src/lib.slime";
const asset = "assets/zone.bin";

function manifest(name, deps = []) {
  const links = deps.map(dep => `${dep} = { path = "${name === "freight" ? "" : "../"}${dep}" }`);
  return `[package]
name = "${name}"
version = "0.1.0"
edition = "0.5"

[lib]
path = "src/lib.slime"

[dependencies]
${links.join("\n")}
`;
}

function tariff(n, leg) {
  const key = 31 * n + 17 * leg;
  return {
    price: 2 + key % 53,
    handling: 1 + key % 17,
    cutoff: 9 + key % 111,
    priority: 5 + key % 79,
    tax: 1 + key % 9,
    stop: 1 + key % 47,
  };
}

function leg(n, i) {
  const t = tariff(n, i);
  return `fn leg_${n}_${i}(mass: i32) -> i32 {
    let freight = mass * ${t.price}
    let bins = (mass + 9) / 10
    let handling = bins * ${t.handling}
    let priority = if mass >= ${t.cutoff} { ${t.priority} } else { 0 }
    let subtotal = freight + handling + priority
    let tax = subtotal * ${t.tax} / 100
    let insurance = freight / 40
    let gross = subtotal + tax + insurance
    gross + ${t.stop}
}
`;
}

function route(n) {
  // Eight 11-line functions and one 12-line function. No padding or comments.
  const legs = series(8).map(i => leg(n, i)).join("");
  const calls = series(8).map(i => `    ${i ? "total +=" : "let mut total ="} leg_${n}_${i}(mass)`);
  const source = `${legs}pub fn quote_${n}(mass: i32) -> i32 {
${calls.join("\n")}
    let landed = settle(total)
    landed + handling_${band(n)}(mass)
}
`;
  assert.equal(source.trimEnd().split("\n").length, 100);
  return source;
}

// Independent integer model. Slime receives only the fixed baseline answers.
// The edits below never regenerate those assertions.
export function price(n, change = {}) {
  const kg = mass(n);
  let cents = 0;
  for (let i = 0; i < 8; i++) {
    const t = tariff(n, i);
    const line = kg * t.price;
    const taxable = line + Math.ceil(kg / 10) * t.handling + (kg < t.cutoff ? 0 : t.priority);
    cents += Math.floor(taxable * (100 + t.tax) / 100) + Math.floor(line / 40) + t.stop;
  }
  if (change.leaf === n) cents++;
  cents += 7 + (change.shared ?? 0) + kg % 13 + band(n);
  if (change.group === band(n)) cents++;
  if (n % 10 === 0) cents += 2 + 4 + 65 + 3 + (change.feature ?? 0);
  return cents;
}

function call(n) {
  const expr = `quote_${n}(${mass(n)})`;
  return n % 10 === 0 ? `with_customs(${expr})` : expr;
}

function consumer(ids) {
  const imports = series(18).map(i => `use ${carrier(i)}.*`).join("\n");
  const tests = ids.map(n => `test "route_${n}" { assert ${call(n)} == ${price(n)} }`).join("\n");
  return `${imports}

trait Charge { fn amount(self) -> i32 }
struct Fee { cents: i32 }
impl Charge for Fee { fn amount(self) -> i32 { self.cents + 4 } }
fn apply<T: Charge>(fee: T) -> i32 { fee.amount() }
struct Declaration { value: i32, duty: i32 }
fn with_customs(value: i32) -> i32 {
    let mut count = 0i32
    comptime for field in Declaration.fields { count += 1i32 }
    let zone = embed("assets/zone.bin")
    value + apply(Fee { cents: 3 }) + count + zone[0usize].to_i32()
}
pub fn sample() -> i32 { ${samples.map(call).join(" + ")} }
${tests}
`;
}

export const samples = [0, 1, 26, 39];
export function baseline(size) {
  const ids = series(size);
  const carriers = series(18).map(carrier);
  const bands = series(Math.ceil(size / 25));
  const rules = bands.map(i => `pub fn handling_${i}(mass: i32) -> i32 { mass % 13 + ${i} }`);
  const files = new Map([
    ["slime.toml", manifest("freight", carriers)],
    [root, consumer(ids)],
    [asset, "A1"],
    ["rates/slime.toml", manifest("rates")],
    [rates, `fn surcharge() -> i32 { 7 }
pub fn settle(total: i32) -> i32 { total + surcharge() }
${rules.join("\n")}
`],
  ]);
  for (const name of carriers) {
    files.set(`${name}/slime.toml`, manifest(name, ["rates"]));
    const routes = ids.filter(n => carrier(n) === name).map(route);
    files.set(`${name}/src/lib.slime`, "use rates.*\n" + routes.join(""));
  }
  return files;
}

export function inventory(files) {
  const lines = [...files].filter(([path]) => path.endsWith(".slime"))
    .flatMap(([, body]) => body.split("\n")).filter(line => line.trim() && !line.trim().startsWith("//"));
  return {
    packages: [...files.keys()].filter(path => path.endsWith("slime.toml")).length,
    tests: lines.filter(line => line.startsWith('test "')).length,
    generatedLoc: lines.length,
    handwrittenLoc: 0,
    routeLoc: lines.filter(line => line.startsWith("pub fn quote_")).length * 100,
    reachableFunctions: lines.filter(line => /^(pub )?fn |^impl Charge for Fee/.test(line)).length,
    reachableTypesAndTraits: lines.filter(line => /^(struct|trait) /.test(line)).length,
  };
}

export function revision(files) {
  return digest(JSON.stringify([...files].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)));
}

export function materialize(dir, files, before = new Map()) {
  const saved = [];
  for (const [path, contents] of files) {
    if (contents === before.get(path)) continue;
    const out = join(dir, path);
    if (!before.has(path)) mkdirSync(dirname(out), { recursive: true });
    writeFileSync(out, contents);
    saved.push(path);
  }
  return saved;
}
