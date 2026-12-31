// Binary-safe line protocol for the Rust verifier. Source data is never run.
import { createInterface } from "node:readline";
import { openTools } from "../tools.mjs";

function hex(s) { return Buffer.from(s).toString("hex"); }

// Canonical observable tree, including signed integers outside the JS safe range.
function record(value) {
  if (typeof value === "string") return "s" + hex(value) + ";";
  if (typeof value === "boolean") return value ? "t" : "f";
  if (typeof value === "number" || typeof value === "bigint") return "i" + value + ";";
  if (Array.isArray(value)) return "[" + value.map(record).join("") + "]";
  const entries = Object.entries(value).sort(([a],[b]) => Buffer.compare(Buffer.from(a),Buffer.from(b)));
  return "{" + entries.map(([k,v]) => record(k) + record(v)).join("") + "}";
}

const tools = await openTools(process.argv[2]);
let last;
for await (const line of createInterface({ input: process.stdin })) {
  const [op, arg, data] = line.split("\t");
  try {
    if (op === "cfg") {
      const result = tools.analyze(JSON.parse(data), Number(arg));
      console.log((last === result ? "hit " : "miss ") + JSON.stringify(result));
      last = result;
    } else if (op === "profile") {
      const pkg = tools.profile(Buffer.from(data, "hex").toString());
      console.log(pkg ? [pkg.name, pkg.version, pkg.edition, pkg.targets.join(","), pkg.trusted].join("|") : "-");
    } else if (op === "manifest") {
      console.log(record(tools.manifest(Buffer.from(data,"hex").toString())));
    } else if (op === "format") {
      const formatted = tools.format(Buffer.from(data,"hex").toString(), arg);
      if (tools.format(formatted, arg) !== formatted) throw Error("second format changed output");
      console.log(hex(formatted));
    } else {
      throw Error("unexpected operation");
    }
  } catch (error) {
    console.log("!" + error.message.replaceAll("\n", " "));
  }
}
