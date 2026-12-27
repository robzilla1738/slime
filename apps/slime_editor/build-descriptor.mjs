// Build the optional native editor transport against the active Node installation.
import {execFileSync} from "node:child_process";
import {mkdirSync} from "node:fs";
import {dirname, join} from "node:path";

if (process.platform !== "darwin") throw Error("The descriptor bridge requires macOS");
const include = join(dirname(process.execPath), "../include/node");
const output = join(import.meta.dirname, "../../target/slime_editor");
mkdirSync(output, {recursive:true});
execFileSync("cc", [
  "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-bundle", "-undefined", "dynamic_lookup",
  "-I", include, join(import.meta.dirname, "descriptor.c"), "-o", join(output, "descriptor.node"),
], {stdio:"inherit"});
