// Keep the revision oracle separate from Slime's planner. One path changes
// at a time. A later stop on an already broken branch must not hide failures.
const main = "src/lib.slime";
const library = "rate/src/lib.slime";
const data = "zone.bin";

function manifest(name, dependency = "") {
  return `[package]
name = "${name}"
version = "0.1.0"
edition = "0.5"
[lib]
path = "src/lib.slime"
${dependency}`;
}

const rules = `fn amount() -> i32 { 1 }
pub fn bill(x: i32) -> i32 { x + amount() }
`;
const offset = rules.indexOf("1 }");
export const setup = {
  "slime.toml": manifest("shop", '[dependencies]\nrate = { path = "rate" }\n'),
  "rate/slime.toml": manifest("rate"),
  [library]: rules,
  "alt/slime.toml": manifest("rate"),
  "alt/src/lib.slime": rules.replace("1 }", "8 }"),
  [data]: "A0",
};

function source(seed) {
  const value = 1000 + seed;
  return `use rate.*
fn local(x: i32) -> i32 { x + ${value} }
fn price(x: i32) -> i32 { local(bill(x)) }
fn visible(k: u32) -> bool { k != 1u32 }
@copy
struct Bin { key: u32 }
trait Cost { fn cost(self) -> i32 }
struct Charge { count: i32 }
impl Cost for Charge { fn cost(self) -> i32 { self.count + 2 } }
fn shared<T: Cost>(part: T) -> i32 { part.cost() }
struct Parcel { weight: i32, tax: i32 }
enum State { Paid, Unpaid }
fn settled(x: State) -> bool {
    match x { State.Paid => true, State.Unpaid => false }
}
test "bill" { assert price(${seed}) == ${seed + value + 1} }
test "source bytes" {
    let bytes = embed("rate/src/lib.slime")
    assert bytes[${offset}usize] == 49u8
}
test "asset" {
    let bytes = embed("zone.bin")
    assert bytes[0usize] == 65u8
}
test "schema" {
    let mut count = 0i32
    comptime for field in Parcel.fields { count += 1i32 }
    assert count == 2
}
test "fee" { assert shared(Charge { count: ${seed} }) == ${seed + 2} }
test "pending" { assert !settled(State.Unpaid) }
test "stock" {
    let mut bins = table.<Bin>.with_capacity(2u32)
    let _ = bins.try_insert(Bin { key: 1u32 })
    bins.retain_mut(|mut bin| { visible(bin.key) })
    assert bins.len() == 0usize
}
test "constant" { assert 2 + 3 == 5 }
`;
}

export function* edits(start, count) {
  const files = {...setup, [main]:source(start)};
  yield {kind:"baseline", files:{...files}, failures:[]};
  let n = 0;
  for (let seed = start; n < count; seed++) {
    const app = source(seed);
    const value = 1000 + seed;
    const schedule = [
      ["embedded source", library, rules.replace("1 }", "2 }"), ["bill","source bytes"]],
      ["asset during failure", data, "B0", ["bill","source bytes","asset"]],
      ["dependency repair", library, rules, ["asset"]],
      ["asset repair", data, "A0"],
      ["private leaf", main, app.replace("x + "+value, "x + "+(value+1)), ["bill"]],
      ["relocate failure", main, "// review\n"+app.replace("x + "+value, "x + "+(value+1)), ["bill"]],
      ["trait implementation", main, app.replace("self.count + 2", "self.count + 3"), ["fee"]],
      ["specialization", main, app.replace("part.cost()", "part.cost() + 1"), ["fee"]],
      ["reflected layout", main, app.replace("tax: i32", "tax: i32, vat: i32"), ["schema"]],
      ["callback callee", main, app.replace("k != 1u32", "k == 1u32"), ["stock"]],
      ["callback body", main, app.replace("visible(bin.key)", "true"), ["stock"]],
      ["enum behavior", main, app.replace("Unpaid => false", "Unpaid => true"), ["pending"]],
      ["nonexhaustive", main, app.replace("Paid, Unpaid", "Paid, Unpaid, Void"), null],
      ["repair match", main, app],
      ["signature", library, rules.replace("x: i32", "x: i32, adjustment: i32").replace("x + amount()", "x + amount() + adjustment"), null],
      ["consumer repair", main, app.replace("bill(x)", "bill(x, 0)")],
      ["signature revert", library, rules, null],
      ["consumer revert", main, app],
      ["same version reroute", "slime.toml", setup["slime.toml"].replace('"rate"', '"alt"'), ["bill"]],
      ["reroute repair", "slime.toml", setup["slime.toml"]],
      ["new failing test", main, app+'test "added" { assert false }\n', ["added"]],
      ["rename failing test", main, app+'test "renamed" { assert false }\n', ["renamed"]],
      ["remove failing test", main, app],
      ["empty suite", main, app.slice(0,app.indexOf('test "bill"'))],
      ["new order", main, source(seed + 1)],
    ];
    // Vary the order of independent failing edits while keeping repairs
    // adjacent to the package or signature changes that require them.
    let state = seed + 1;
    for (let i=11; i>6; i--) {
      state = (Math.imul(state,1664525)+1013904223) >>> 0;
      const other = 6 + state % (i-5);
      [schedule[i],schedule[other]] = [schedule[other],schedule[i]];
    }
    for (const [kind,path,contents,failures=[]] of schedule) {
      if (n++ === count) return;
      if (files[path] === contents) throw Error("unchanged edit: "+kind);
      files[path] = contents;
      yield {kind,path,files:{...files},failures};
    }
  }
}
