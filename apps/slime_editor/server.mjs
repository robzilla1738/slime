// Single-user loopback editor. The command line chooses the project once.
// Browser requests use file indexes, never paths or compiler arguments.
import {isUtf8} from "node:buffer";
import {spawn} from "node:child_process";
import {createHash, randomUUID} from "node:crypto";
import {accessSync, constants, closeSync, fchmodSync, fstatSync, fsyncSync, lstatSync, openSync, readFileSync, readSync,
  readdirSync, realpathSync, renameSync, statSync, unlinkSync, writeFileSync} from "node:fs";
import {createRequire} from "node:module";
import {createServer} from "node:http";
import {basename, dirname, join, resolve} from "node:path";
import {pathToFileURL} from "node:url";
import {gzipSync, brotliCompressSync} from "node:zlib";

const here = import.meta.dirname;
const build = resolve(here, "../../target/slime_editor");
// Only the trusted local launcher can supply this private inherited channel.
const offers = process.argv[3] === "--offer-fd3";
const slime = offers ? resolve(process.argv[4]) : resolve(here, "../../target/release/slime");
const transport = offers ? createRequire(import.meta.url)(join(build, "descriptor.node")) : null;
const limit = 256 * 1024;
const utf8 = new TextDecoder("utf-8", {fatal:true, ignoreBOM:true});
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const measuring = typeof process.send === "function";

function client() {
  const files = new Map();
  function add(dir, name, type, route = "/" + name) {
    files.set(route, {type, bytes:readFileSync(join(dir, name))});
  }
  add(here,"index.html","text/html; charset=utf-8","/");
  add(here,"editor.css","text/css");
  add(here,"app.mjs","text/javascript");
  add(here,"inspector.mjs","text/javascript");
  add(build,"highlight.wasm","application/wasm");
  add(build,"highlight.mjs","text/javascript");
  const runtime = files.get("/highlight.mjs").bytes.toString().match(/slime_host\.[a-f0-9]+\.mjs/);
  if (!runtime) throw Error("Rebuild the Slime web bindings");
  add(build,runtime[0],"text/javascript");
  return files;
}

class Problem extends Error {
  constructor(status, text) {
    super(text);
    this.status = status;
  }
}

function list(root, dir = "") {
  return readdirSync(join(root,dir), {withFileTypes:true}).flatMap(entry => {
    if (entry.name.startsWith(".") || ["target","node_modules","dist"].includes(entry.name)) return [];
    const path = join(dir,entry.name);
    if (entry.isDirectory()) return list(root,path);
    if (!entry.isFile() || !entry.name.endsWith(".slime")) return [];
    return [path];
  });
}

// Keep a single descriptor, including the first open after an external
// replacement. Always reread bytes at offset zero and recheck the path.
let resident;
function remember(path, fd) {
  const old = resident;
  resident = {path, fd};
  if (old) closeSync(old.fd);
}

function sameSnapshot(before, after) {
  return after?.dev === before.dev && after.ino === before.ino &&
    after.nlink === before.nlink && after.mode === before.mode &&
    after.size === before.size && after.mtimeNs === before.mtimeNs &&
    after.ctimeNs === before.ctimeNs;
}

// Save and open run synchronously. No borrowed bytes may outlive that
// call or cross an await. Keep the original and replacement independent
// through the last byte comparison, then reuse the verification space.
const original = Buffer.allocUnsafe(limit + 1);
const replacement = Buffer.allocUnsafe(limit);
const verification = Buffer.allocUnsafe(limit + 1);

function readBytes(fd, size, storage) {
  if (size > limit) throw new Problem(413,"This file exceeds the 256 KiB limit.");
  const bytes = storage.subarray(0, Number(size) + 1);
  let used = 0;
  while (used < bytes.length) {
    const count = readSync(fd, bytes, used, bytes.length - used, used);
    if (!count) break;
    used += count;
  }
  if (used !== Number(size)) throw new Problem(409, "File changed while reading. Reopen it.");
  return bytes.subarray(0, used);
}

function readSource(path, storage = original) {
  if (realpathSync(path) !== path) throw new Problem(409, "The path changed. Start a new session.");
  const reuse = resident?.path === path && matchingEntry(path, resident.fd);
  if (reuse) accessSync(path, constants.R_OK);
  const fd = reuse ? resident.fd : openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd, {bigint:true});
    if (!stat.isFile() || stat.nlink !== 1n) throw new Problem(409,"Only regular, unlinked source files can be edited.");
    const bytes = readBytes(fd, stat.size, storage);
    const entry = lstatSync(path, {bigint:true, throwIfNoEntry:false});
    if (!sameSnapshot(stat,entry)) throw new Problem(409, "File changed while reading. Reopen it.");
    if (!reuse) remember(path,fd);
    return {bytes, stat, mode:stat.mode};
  } finally {
    if (resident?.fd !== fd) closeSync(fd);
  }
}

function decodeSource(bytes) {
  let text;
  try { text = utf8.decode(bytes); }
  catch { throw new Problem(422, "Choose a UTF-8 file."); }
  const crlf = text.includes("\r\n");
  if (/\r(?!\n)/.test(text) || (crlf && /(?<!\r)\n/.test(text))) {
    throw new Problem(422, "This file has unsupported or mixed line endings.");
  }
  return {text,crlf};
}

function matchingEntry(path, fd) {
  const owned = fstatSync(fd, {bigint:true});
  const entry = lstatSync(path, {bigint:true, throwIfNoEntry:false});
  if (entry?.dev === owned.dev && entry.ino === owned.ino) return entry;
}

function save(path, previous, text) {
  const current = readSource(path);
  // The common LF case only needs validation. Avoid constructing a full
  // second JS string for the saved copy while the edit is also resident.
  const crlf = current.bytes.includes(13);
  if (crlf) decodeSource(current.bytes); // reject mixed or lone carriage returns
  else if (!isUtf8(current.bytes)) throw new Problem(422, "Choose a UTF-8 file.");
  if (digest(current.bytes) !== previous) throw new Problem(409, "Changed on disk. Copy your edits before reopening this file.");
  const output = crlf ? text.replaceAll("\n","\r\n") : text;
  if (Buffer.byteLength(output) > limit) throw new Problem(413, "Save exceeds the 256 KiB limit.");
  const bytes = replacement.subarray(0, replacement.write(output));
  // Keep the inode and its file watches when the verified disk bytes match.
  if (current.bytes.equals(bytes)) return {version:previous};
  // Stage beside this file so replacing it after flush is atomic.
  const stage = join(dirname(path), ".slime-save-" + randomUUID());
  const fd = openSync(stage, "wx+", 0o600);
  try {
    writeFileSync(fd,bytes);
    fchmodSync(fd,Number(current.mode & 0o777n));
    fsyncSync(fd);
    const latest = readSource(path, verification);
    const sameBytes = latest.bytes.equals(current.bytes);
    if (!sameBytes || !sameSnapshot(current.stat,latest.stat)) {
      // Preserve the validation error for changed bytes that can no longer be edited.
      if (!sameBytes) decodeSource(latest.bytes);
      throw new Problem(409, "File changed during save. Copy your edits before reopening.");
    }
    const entry = matchingEntry(stage,fd);
    if (entry?.nlink !== 1n || entry.mode !== current.mode || entry.size !== BigInt(bytes.length)
        || !readBytes(fd, entry.size, verification).equals(bytes)
        || !sameSnapshot(entry,lstatSync(stage, {bigint:true, throwIfNoEntry:false}))) {
      throw new Problem(409, "Staging file changed during save. Copy your edits before reopening.");
    }
    // The source can change while validating the staged bytes.
    if (!sameSnapshot(latest.stat,lstatSync(path, {bigint:true, throwIfNoEntry:false}))) {
      throw new Problem(409, "File changed during save. Copy your edits before reopening.");
    }
    // Queue before rename triggers the vnode event. A missed offer only
    // costs an open. Even a failed rename cannot make the watcher accept
    // bytes from a staging file that does not match the watched path.
    transport?.offer(3,fd);
    renameSync(stage,path);
    remember(path,fd);
  } catch (error) {
    try {
      if (matchingEntry(stage,fd)) unlinkSync(stage);
    } catch {
      // Cleanup is best-effort so it cannot obscure the save error.
    }
    throw error;
  } finally {
    if (resident?.fd !== fd) closeSync(fd);
  }
  return {version:digest(bytes)};
}

function frame(message) {
  const body = JSON.stringify({jsonrpc:"2.0",...message});
  return "Content-Length: " + Buffer.byteLength(body) + "\r\n\r\n" + body;
}

const maxReply = 4 << 20;

// The transport may split UTF-8, headers or bodies across arbitrary chunks.
async function* replies(stream) {
  let bytes = Buffer.alloc(0);
  for await (const chunk of stream) {
    bytes = bytes.length ? Buffer.concat([bytes,chunk]) : chunk;
    while (bytes.length) {
      const end = bytes.indexOf("\r\n\r\n");
      if (end < 0 && bytes.length < 128) break;
      const length = Number(bytes.toString("ascii",0,end).match(/^Content-Length: (\d+)$/)?.[1]);
      if (end < 0 || end > 128 || !length || length > maxReply) throw Error("Invalid LSP frame");
      const next = end + 4 + length;
      if (next > bytes.length) break;
      const message = JSON.parse(utf8.decode(bytes.subarray(end+4,next)));
      bytes = bytes.subarray(next);
      yield {message, size:next};
    }
  }
  throw Error("Language server stopped");
}

function openSession(root, uri) {
  const child = spawn(slime,["lsp"],{cwd:root, stdio:["pipe","pipe","ignore"]});
  child.on("error", error => child.stdout.destroy(error));
  child.stdin.on("error", () => child.kill());
  return {child, uri, version:0, messages:replies(child.stdout)};
}

// A session owns exactly one overlay. Do not forward browser-supplied
// paths, compiler arguments or arbitrary LSP methods.
function diagnosticsFor(root) {
  let session;
  let queue = Promise.resolve();
  let pending = 0;

  async function diagnose(path, text) {
    if (realpathSync(path) !== path) throw new Problem(409,"The path changed. Start a new session.");
    const uri = pathToFileURL(path).href;
    const start = performance.now();
    if (session?.uri !== uri || session.child.exitCode !== null || session.child.signalCode) {
      session?.child.kill();
      session = openSession(root,uri);
    }
    const {child,messages} = session;
    const version = ++session.version;
    const requests = version === 1 ? [
      {id:0,method:"initialize",params:{rootUri:pathToFileURL(root).href,capabilities:{},
        initializationOptions:{slimeSingleBuffer:true}}},
      {method:"initialized",params:{}},
    ] : [];
    requests.push({id:version,method:"slime/checkBuffer",params:{symbolFormat:"lines",textDocument:{uri,version,text}}});
    const input = requests.map(frame).join("");
    const timeout = setTimeout(() => child.kill("SIGKILL"),8000);
    try {
      child.stdin.write(input);
      let bytes = 0;
      async function reply(id) {
        const {message, size} = (await messages.next()).value;
        bytes += size;
        if (bytes > maxReply || message.jsonrpc !== "2.0" || message.id !== id
            || message.error || !message.result) throw Error("Invalid LSP reply");
        return message.result;
      }
      if (version === 1) await reply(0);
      const result = await reply(version);
      if (result.uri !== uri || result.version !== version || typeof result.reused !== "boolean"
          || !Array.isArray(result.diagnostics) || !Array.isArray(result.symbols)) {
        throw Error("Incomplete or mismatched buffer check");
      }
      const elapsed = performance.now() - start;
      if (measuring) process.send({lsp:{elapsedMs:elapsed, stdinBytes:Buffer.byteLength(input),
        stdoutBytes:bytes, pid:child.pid, version, reused:result.reused}});
      return {...reportFor(result,elapsed), version:digest(text), reused:result.reused};
    } catch {
      child.kill();
      session = null;
      throw new Problem(503,"The Slime language server stopped. Retry the check.");
    } finally {
      clearTimeout(timeout);
    }
  }

  return (path,text) => {
    if (pending >= 8) throw new Problem(503,"Too many checks in progress. Retry the check.");
    pending++;
    const result = queue.then(() => diagnose(path,text));
    queue = result.catch(() => {}).finally(() => pending--);
    return result;
  };
}

function reportFor(result,elapsed) {
  const diagnostics = result.diagnostics.map(({severity,code,message,range}) => ({
    severity, code, range, message:/(file:\/\/|(?:^|[\s`'"])(?:\/|\.\.\/))\S+/.test(message) ? "Check the project paths in the terminal." : message,
  }));
  const symbols = result.symbols.map(symbol => {
    // Older compilers ignore symbolFormat and send full DocumentSymbols.
    const [name,kind,line] = Array.isArray(symbol)
      ? symbol : [symbol.name,symbol.kind,symbol.selectionRange.start.line];
    if (typeof name !== "string" || !Number.isInteger(kind) || !Number.isInteger(line) || line < 0) {
      throw Error("Invalid outline entry");
    }
    return {name,kind,line};
  });
  return {diagnostics, symbols, milliseconds:Math.round(elapsed)};
}

async function body(req) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > limit * 6 + 1024) throw new Problem(413,"Request too large.");
    chunks.push(chunk);
  }
  // Only borrow storage after the last asynchronous read. Large escaped
  // requests still use a temporary buffer up to the existing request cap.
  const input = size <= verification.length ? verification.subarray(0, size) : Buffer.allocUnsafe(size);
  let offset = 0;
  for (const chunk of chunks) offset += chunk.copy(input, offset);
  try { return JSON.parse(utf8.decode(input)); }
  catch { throw new Problem(400,"Invalid request."); }
}

function workspace(root) {
  const manifest = join(root,"slime.toml");
  if (realpathSync(manifest) !== manifest || !statSync(manifest).isFile()) throw Error("Choose a Slime project");
  const paths = list(root).sort();
  const diagnose = diagnosticsFor(root);
  const first = Math.max(0,paths.findIndex(p => /^src\/(main|lib)\.slime$/.test(p)));
  return async (route, data) => {
    if (route === "/project") return {name:basename(root),paths,first,limit};
    if (!Number.isInteger(data?.id) || !paths[data.id]) throw new Problem(400,"Select a project file.");
    const path = join(root,paths[data.id]);
    if (route === "/open") {
      const {bytes} = readSource(path);
      const {text,crlf} = decodeSource(bytes);
      return {text:crlf ? text.replaceAll("\r\n","\n") : text, version:digest(bytes), crlf};
    }
    if (typeof data.text !== "string" || !data.text.isWellFormed() || data.text.includes("\r")) {
      throw new Problem(400,"Use UTF-8 source text.");
    }
    if (Buffer.byteLength(data.text) > limit) throw new Problem(413, "Buffer exceeds the 256 KiB limit.");
    if (route === "/save") {
      const saved = save(path,data.version,data.text);
      if (data.check !== true) return saved;
      // The write is committed. Even if the compiler exits, return the new
      // disk version so retrying the check cannot produce a false conflict.
      try {
        return {...saved,report:await diagnose(path,data.text)};
      } catch (error) {
        return {...saved,checkError:error instanceof Problem ? error.message : "Retry the check."};
      }
    }
    if (route === "/check") return diagnose(path,data.text);
    throw new Problem(404,"Unknown operation.");
  };
}

function start(root) {
  const project = workspace(root);
  const assets = client();
  const server = createServer(async (req,res) => {
    const host = "127.0.0.1:" + server.address().port;
    const route = req.url;
    function send(status,bytes,type = "application/json") {
      // A save returns a short digest. A fresh deflater for each tiny
      // response costs more memory and usually more wire bytes.
      const encodings = req.headers["accept-encoding"] ?? "";
      const gzip = /\bgzip\b/.test(encodings) &&
        (bytes.length >= 128 || /identity|\*/i.test(encodings));
      const zipped = measuring ? gzipSync(bytes,{level:9}) : gzip ? gzipSync(bytes,{level:1}) : null;
      res.writeHead(status,{
        "Content-Type":type, "Cache-Control":"no-store","X-Content-Type-Options":"nosniff",
        "Content-Security-Policy":"default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        "Cross-Origin-Resource-Policy":"same-origin",
        ...(gzip ? {"Content-Encoding":"gzip"} : {}),
      }).end(gzip ? zipped : bytes);
      if (measuring) process.send({request:{route,status,method:req.method,uploadBytes:Number(req.headers["content-length"] ?? 0),
        raw:bytes.length,gzip:zipped.length,brotli:brotliCompressSync(bytes).length},
        service:{peakResidentBytes:process.resourceUsage().maxRSS*1024,heapBytes:process.memoryUsage().heapUsed}});
    }
    try {
      if (req.headers.host !== host) throw new Problem(403,"Loopback only.");
      if (req.method === "GET") {
        const asset = assets.get(route);
        if (!asset) throw new Problem(404,"Unknown file.");
        return send(200,asset.bytes,asset.type);
      }
      if (req.method !== "POST" || req.headers.origin !== "http://" + host || req.headers["content-type"] !== "application/json") {
        throw new Problem(403,"Open this session in its own browser tab.");
      }
      send(200,Buffer.from(JSON.stringify(await project(route,await body(req)))));
    } catch (err) {
      const known = err instanceof Problem;
      send(known ? err.status : 500, Buffer.from(JSON.stringify({error:known ? err.message : "Could not access the project. Check the file and retry."})));
    }
  });
  server.listen(0,"127.0.0.1",() => {
    const url = "http://127.0.0.1:" + server.address().port + "/";
    if (measuring) {
      const libraries = new Set(process.report.getReport().sharedObjects);
      libraries.add(process.execPath);
      const files = Array.from(libraries,file => statSync(file,{throwIfNoEntry:false})).filter(Boolean);
      process.send({url,nodeFiles:{measurableObjects:files.length,
        missingObjects:libraries.size-files.length,bytes:files.reduce((n,file) => n+file.size,0)}});
    }
    else console.log("Slime editor • " + basename(root) + "\n" + url);
  });
}

if (process.argv.length !== (offers ? 5 : 3)) throw Error("Usage: node apps/slime_editor/server.mjs <trusted project directory>");
start(realpathSync(process.argv[2]));
