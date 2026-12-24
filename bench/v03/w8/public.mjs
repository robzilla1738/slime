import path from "node:path";
import { pathToFileURL } from "node:url";
import { build, digest, here, inspect, publicPin } from "./archive.mjs";
import { check as checkClients, scratch, stage as stageClients } from "./consumer.mjs";

export function stage(archive, expected) {
  return stageClients(inspect(archive, expected), expected);
}

export function check(archive, expected, clients) {
  return checkClients(inspect(archive, expected), archive, expected, clients);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...args] = process.argv.slice(2);
  let output;
  if (command === "pin" && !args.length) output = publicPin();
  else if (command === "build" && (args.length === 0 || args.length === 2)) {
    const archive = build(scratch(), args[0] && path.resolve(args[0]), args[1]);
    output = { archive, archive_sha256: digest(archive), origin: inspect(archive, digest(archive)).manifest.origin };
  } else if (command === "stage" && args.length === 2) {
    output = stage(path.resolve(args[0]), args[1]);
  } else if (command === "check" && args.length === 3) {
    output = check(path.resolve(args[0]), args[1], path.resolve(args[2]));
  } else if (command === "control" && !args.length) {
    const archive = build(scratch());
    output = { archive, ...check(archive, digest(archive), path.join(here, "reference")) };
  } else throw Error("use pin | build [SDK_TGZ SDK_SHA256] | stage LENS_TGZ SHA256 | check LENS_TGZ SHA256 CLIENT_DIR | control");
  console.log(JSON.stringify(output, null, 2));
}
