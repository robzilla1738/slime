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
const slime = offers ? resolve(process.argv[4]) : process.env.SLIME_BIN ? resolve(process.env.SLIME_BIN) : resolve(here, "../../target/release/slime");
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
  add(here,"debug.mjs","text/javascript");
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

function dapFrame(message) {
  const body = JSON.stringify(message);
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

const DEBUG_ACTIONS = new Set(["continue","next","stepIn","stepOut","stepBack","reverseContinue","pause"]);
const DEBUG_STOP_ACTIONS = new Set(["configurationDone",...DEBUG_ACTIONS]);
const DEBUG_SCOPES = ["Parameters","Locals","Globals","Write History"];
const FN_NAME_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

// Manages one live `slime dap --live` child process per editor server.
// Only integer file indexes and validated DAP arguments cross the HTTP boundary.
function debugFor(root, paths) {
  let active = null;
  let queue = Promise.resolve();

  function relSource(p) {
    if (typeof p !== "string" || !p) return "";
    if (p.startsWith(root + "/")) return p.slice(root.length + 1);
    if (p === root) return basename(root);
    return p.startsWith("/") ? basename(p) : p;
  }

  function sanitizeFrames(frames) {
    return (frames ?? []).map(f => ({
      id: f.id,
      name: f.name,
      line: f.line,
      column: f.column,
      source: {path: relSource(f.source?.path)},
    }));
  }

  function sanitizeException(exc) {
    if (!exc) return null;
    if (!exc.details) return {exceptionId: exc.exceptionId, description: exc.description};
    return {
      exceptionId: exc.exceptionId,
      description: exc.description,
      details: {
        message: exc.details.message,
        line: exc.details.line,
        column: exc.details.column,
        source: {path: relSource(exc.details.source?.path)},
        beforeWriteTarget: exc.details.beforeWriteTarget,
        beforeWriteValue: exc.details.beforeWriteValue,
      },
    };
  }

  function killActive() {
    if (!active) return;
    const old = active;
    active = null;
    try { old.child.kill(); } catch {}
  }

  process.once("exit", killActive);

  function spawnSession(fileId, path, fnName) {
    killActive();
    const args = ["dap","--live",path,"--capture"];
    if (fnName) args.push("--fn",fnName);
    const child = spawn(slime,args,{cwd:root,stdio:["pipe","pipe","ignore"]});
    child.on("error",error => child.stdout.destroy(error));
    child.stdin.on("error",() => child.kill());
    active = {child, fileId, path, seq:0, reason:"entry", threadId:0, generation:0,
      breakpoints:[], loadedPaths:[], messages:replies(child.stdout)};
    return active;
  }

  function resolveDapPath(fileId) {
    const rel = paths[fileId];
    if (!active || !rel) return active?.path ?? "";
    const exact = active.loadedPaths.find(p => p === rel);
    if (exact) return exact;
    const matches = active.loadedPaths.filter(p => p.endsWith("/" + rel));
    return matches.length === 1 ? matches[0] : active.path;
  }

  async function send(command, args) {
    const sess = active;
    if (!sess || sess.child.exitCode !== null || sess.child.signalCode) {
      throw new Problem(409,"No active debug session.");
    }
    const seq = ++sess.seq;
    const expectStop = DEBUG_STOP_ACTIONS.has(command);
    const timeout = setTimeout(() => sess.child.kill("SIGKILL"),10000);
    try {
      sess.child.stdin.write(dapFrame({seq,type:"request",command,...(args ? {arguments:args} : {})}));
      let response = null;
      let stopped = null;
      while (!response || (expectStop && !stopped)) {
        const next = await sess.messages.next();
        if (next.done) throw Error("Debugger exited");
        const msg = next.value.message;
        if (msg.type === "event") {
          if (msg.event === "stopped") {
            stopped = msg.body ?? {};
            sess.reason = stopped.reason ?? sess.reason;
            if (Number.isInteger(stopped.threadId)) sess.threadId = stopped.threadId;
          } else if (msg.event === "terminated" && expectStop) {
            stopped = {reason:"exit",threadId:sess.threadId};
          }
          continue;
        }
        if (msg.type === "response" && msg.request_seq === seq) response = msg;
      }
      if (!response.success) throw new Problem(422, response.message || `DAP ${command} failed.`);
      return {body:response.body ?? {}, stopped};
    } catch (err) {
      if (err instanceof Problem) throw err;
      killActive();
      throw new Problem(503,"The Slime debugger stopped. Restart the debug session.");
    } finally {
      clearTimeout(timeout);
    }
  }

  async function loadFrame(frameId) {
    const scopes = (await send("scopes",{frameId})).body.scopes ?? [];
    const variables = {};
    for (const s of scopes) {
      if (!DEBUG_SCOPES.includes(s.name) || !(s.variablesReference > 0)) continue;
      const res = await send("variables",{variablesReference:s.variablesReference,start:0,count:64});
      variables[s.name] = res.body.variables ?? [];
    }
    return {scopes, variables};
  }

  async function snapshot() {
    if (!active) return {active:false};
    const threads = (await send("threads")).body.threads ?? [];
    const tid = Number.isInteger(active.threadId) ? active.threadId : (threads[0]?.id ?? 0);
    const frames = sanitizeFrames((await send("stackTrace",{threadId:tid})).body.stackFrames);
    const top = frames[0];
    const {scopes, variables} = top ? await loadFrame(top.id) : {scopes:[], variables:{}};
    const exception = sanitizeException((await send("exceptionInfo")).body);
    const tasks = (await send("slime/taskWaitChain")).body;
    const heap = (await send("slime/heapView")).body;
    const device = (await send("slime/deviceView")).body;
    const visibility = (await send("slime/optVisibility")).body;
    return {
      active:true,
      fileId:active.fileId,
      reason:active.reason,
      threadId:tid,
      generation:active.generation,
      breakpoints:active.breakpoints,
      threads,
      frames,
      scopes,
      variables,
      exception,
      tasks,
      heap,
      device,
      visibility:{
        profile:visibility.profile,
        total:visibility.total ?? 0,
        recoverable:visibility.recoverable ?? 0,
        explained_out:visibility.explained_out ?? 0,
      },
    };
  }

  function cleanLines(raw) {
    if (raw === undefined) return [];
    if (!Array.isArray(raw) || raw.length > 128) throw new Problem(400,"Invalid breakpoints.");
    return raw.map(n => {
      if (!Number.isInteger(n) || n < 1 || n > 1_000_000) throw new Problem(400,"Invalid breakpoint line.");
      return n;
    });
  }

  async function handle(route, data) {
    if (route === "/debug/state") return snapshot();
    if (route === "/debug/stop") {
      if (active) {
        try { await send("disconnect"); } catch {}
        killActive();
      }
      return {active:false};
    }
    if (route === "/debug/start") {
      if (!Number.isInteger(data?.id) || !paths[data.id]) throw new Problem(400,"Select a project file.");
      const path = join(root,paths[data.id]);
      if (realpathSync(path) !== path) throw new Problem(409,"The path changed. Start a new session.");
      if (data.fn !== undefined && (typeof data.fn !== "string" || !FN_NAME_RE.test(data.fn))) {
        throw new Problem(400,"Invalid function name.");
      }
      const lines = cleanLines(data.lines);
      const sess = spawnSession(data.id,path,data.fn);
      await send("initialize",{adapterID:"slime-editor"});
      await send("launch");
      const loaded = await send("loadedSources");
      sess.loadedPaths = (loaded.body.sources ?? []).map(s => s.path).filter(p => typeof p === "string");
      if (lines.length) {
        const bpPath = resolveDapPath(data.id);
        const bpRes = await send("setBreakpoints",{source:{path:bpPath},breakpoints:lines.map(line => ({line}))});
        sess.breakpoints = bpRes.body.breakpoints ?? [];
      }
      await send("configurationDone");
      return snapshot();
    }
    if (route === "/debug/step") {
      if (!DEBUG_ACTIONS.has(data?.action)) throw new Problem(400,"Unknown debug action.");
      await send(data.action);
      return snapshot();
    }
    if (route === "/debug/breakpoints") {
      if (!Number.isInteger(data?.id) || !paths[data.id]) throw new Problem(400,"Select a project file.");
      const lines = cleanLines(data.lines);
      if (!active || active.fileId !== data.id) throw new Problem(409,"Start debugging this file first.");
      const bpPath = resolveDapPath(data.id);
      const bpRes = await send("setBreakpoints",{source:{path:bpPath},breakpoints:lines.map(line => ({line}))});
      active.breakpoints = bpRes.body.breakpoints ?? [];
      return {breakpoints:active.breakpoints};
    }
    if (route === "/debug/frame") {
      if (!Number.isInteger(data?.frameId) || data.frameId < 1) throw new Problem(400,"Invalid frame.");
      return loadFrame(data.frameId);
    }
    if (route === "/debug/variables") {
      if (!Number.isInteger(data?.variablesReference) || data.variablesReference < 1) {
        throw new Problem(400,"Invalid variablesReference.");
      }
      const start = Number.isInteger(data.start) && data.start >= 0 ? data.start : 0;
      const count = Number.isInteger(data.count) && data.count > 0 && data.count <= 128 ? data.count : 64;
      const res = await send("variables",{variablesReference:data.variablesReference,start,count});
      return {variables:res.body.variables ?? []};
    }
    if (route === "/debug/eval") {
      if (typeof data?.expression !== "string" || !data.expression.trim() || Buffer.byteLength(data.expression) > 512) {
        throw new Problem(400,"Enter a short expression to evaluate.");
      }
      const args = {expression:data.expression.trim()};
      if (Number.isInteger(data.frameId) && data.frameId >= 1) args.frameId = data.frameId;
      const res = await send("evaluate",args);
      return {
        result:res.body.result ?? "",
        type:res.body.type ?? "",
        variablesReference:res.body.variablesReference ?? 0,
      };
    }
    if (route === "/debug/hot-swap") {
      if (typeof data?.text !== "string" || !data.text.isWellFormed() || data.text.includes("\r")) {
        throw new Problem(400,"Use UTF-8 source text.");
      }
      if (Buffer.byteLength(data.text) > limit) throw new Problem(413,"Buffer exceeds the 256 KiB limit.");
      const swap = (await send("slime/hotSwap",{source:data.text})).body;
      if (swap.status === "committed" && Number.isInteger(swap.to_gen) && active) {
        active.generation = swap.to_gen;
      }
      return {swap, snapshot:await snapshot()};
    }
    throw new Problem(404,"Unknown debug operation.");
  }

  return (route, data) => {
    const result = queue.then(() => handle(route,data));
    queue = result.catch(() => {});
    return result;
  };
}

function workspace(root) {
  const manifest = join(root,"slime.toml");
  if (realpathSync(manifest) !== manifest || !statSync(manifest).isFile()) throw Error("Choose a Slime project");
  const paths = list(root).sort();
  const diagnose = diagnosticsFor(root);
  const debug = debugFor(root,paths);
  const first = Math.max(0,paths.findIndex(p => /^src\/(main|lib)\.slime$/.test(p)));
  return async (route, data) => {
    if (route === "/project") return {name:basename(root),paths,first,limit};
    if (route.startsWith("/debug/")) return debug(route,data);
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
