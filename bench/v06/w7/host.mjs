// One last successful object for one pinned C++17 translation unit, held
// in the current process. Never persist or reuse a previously linked binary.
import {readFileSync} from "node:fs";
import {join} from "node:path";
import {createHash} from "node:crypto";
import {run} from "./verify.mjs";

function digest(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

export class HostObject {
  #previous;

  link(out, args) {
    // W7 passes one absolute .cpp path followed by its new static library
    // and linker arguments. Generated includes use the current output
    // directory so line markers stay stable across fresh build locations.
    const start = performance.now();
    const index = args.findIndex(arg=>arg.endsWith(".cpp"));
    if (index < 1 || !args[index+1]?.endsWith(".a")) throw Error("Unexpected W7 command");
    const flags = args.slice(0,index).map(arg=>arg==="-I"+out ? "-I." : arg);
    const source = args[index];
    const preprocessed = join(out,"consumer.ii");
    const prep = run(out,"c++",[...flags,"-E",source,"-o",preprocessed]);
    if (prep.status) return {result:prep, reused:false, phase:"preprocess"};
    const key = digest(Buffer.concat([Buffer.from(JSON.stringify([flags,source])+"\0"),
      readFileSync(preprocessed)]));
    const prepMs = performance.now()-start;
    const cached = this.#previous;
    const reused = cached?.key===key && digest(readFileSync(cached.path))===cached.digest;
    if (!reused) {
      const path = join(out,"consumer.o");
      // Compile the exact bytes fingerprinted above, without a second
      // header read. Include search options apply only to preprocessing.
      const compile = run(out,"c++",[...flags.filter(f=>!f.startsWith("-I")),
        "-c",preprocessed,"-o",path]);
      if (compile.status) return {result:compile,reused:false,phase:"compile",prepMs,key};
      this.#previous = {key,path,digest:digest(readFileSync(path))};
    }
    const linkArgs = [...flags.filter(f=>!f.startsWith("-I")),this.#previous.path,...args.slice(index+1)];
    const result = run(out,"c++",linkArgs);
    return {result,reused,phase:"link",prepMs,key,object:this.#previous.digest};
  }
}
