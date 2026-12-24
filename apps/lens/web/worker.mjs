import {Index} from "./scan.mjs";
import {loadLib} from "lens-core";
let index;
self.onmessage = async ({data}) => {
  const {id, op, args} = data;
  try {
    if (op === "open") {
      const core = await loadLib(args.wasm);
      index = new Index(core, args.file);
      const result = await index.scan(progress => postMessage({progress}));
      postMessage({id, result});
    } else {
      const result = await index[op](...args);
      postMessage({id, result});
    }
  } catch (e) {
    postMessage({id, error: e.message});
  }
};
