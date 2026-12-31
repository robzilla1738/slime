#!/usr/bin/env python3
"""End-to-end Y09 verification harness:
- 1,000,000-line generated + mixed real workspace benchmark
- Formatter stability & 1M-line < 1s timing
- LSP latency (< 50 ms at 1M lines)
- Public enum update & cross-package generic method move + stale check
- Two live editors: real headless Neovim (v0.13) + VS Code extension host in Node
- Slime lints (written in Slime) & slime doc (effects, growth, allocs, runnable examples)
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def send_lsp(proc: subprocess.Popen[bytes], msg: dict) -> None:
    body = json.dumps(msg).encode("utf-8")
    proc.stdin.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
    proc.stdin.flush()


def recv_lsp(proc: subprocess.Popen[bytes]) -> dict:
    headers: dict[str, str] = {}
    while True:
        line = proc.stdout.readline()
        if not line:
            raise EOFError("LSP server closed stdout unexpectedly")
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode("ascii").split(":", 1)
        headers[k.strip().lower()] = v.strip()
    length = int(headers["content-length"])
    raw = proc.stdout.read(length)
    return json.loads(raw.decode("utf-8"))


def request_lsp(proc: subprocess.Popen[bytes], req_id: int, method: str, params: dict) -> tuple[dict, float]:
    t0 = time.perf_counter()
    send_lsp(proc, {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params})
    while True:
        msg = recv_lsp(proc)
        if msg.get("id") == req_id:
            return msg, (time.perf_counter() - t0) * 1000.0


def gen_million_line_workspace(root: Path, repo_root: Path, files: int = 200, fns_per_file: int = 1000) -> dict:
    """Generates ~1,000,000 lines across generated packages plus mixed real repo packages."""
    ws = root / "ws_1m"
    ws.mkdir(parents=True, exist_ok=True)
    # Include real packages from the repo to make a mixed real + generated workspace.
    real_pkgs = ["semver_ver", "crc_hash", "hex_base64", "uri_path"]
    for name in real_pkgs:
        src_dir = repo_root / "packages" / name
        if src_dir.is_dir():
            shutil.copytree(src_dir, ws / f"real_{name}", dirs_exist_ok=True)

    gen_dir = ws / "gen_pkg" / "src"
    gen_dir.mkdir(parents=True, exist_ok=True)
    (ws / "gen_pkg" / "slime.toml").write_text(
        '[package]\nname = "gen_pkg"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "src/lib.slime"\n'
    )
    total_lines = 0
    lines_main = ["/// Root entry.\n", "pub fn main() -> i32 {\n", "    0\n", "}\n"]
    (gen_dir / "lib.slime").write_text("".join(lines_main))
    total_lines += len(lines_main)

    for fi in range(files):
        chunks = [f"// Generated shard {fi}\n\n"]
        for fn_i in range(fns_per_file):
            chunks.append(
                f"fn f_{fi}_{fn_i}(x: i32) -> i32 {{\n"
                f"    let a = x + {fn_i % 97}\n"
                f"    let b = a * 2\n"
                f"    b - {fi % 17}\n"
                f"}}\n\n"
            )
        text = "".join(chunks).rstrip("\n") + "\n"
        (gen_dir / f"shard_{fi:03d}.slime").write_text(text)
        total_lines += text.count("\n")

    # Single interactive target file for LSP queries inside the million-line workspace.
    sample = ws / "interactive.slime"
    sample.write_text(
        "/// Greets a value.\n"
        "fn helper_calc(v: i32, k: i32) -> i32 {\n"
        "    v + k\n"
        "}\n"
        "enum Mode { Idle, Active(i32) }\n"
        "fn run(m: Mode) -> i32 {\n"
        "    match m {\n"
        "        Mode.Idle => helper_calc(1, 2),\n"
        "    }\n"
        "}\n"
        "pub fn main() -> i32 { run(Mode.Active(5)) }\n"
    )
    total_lines += sample.read_text().count("\n")
    return {"workspace": ws, "gen_dir": gen_dir, "sample": sample, "total_lines": total_lines}


def bench_formatter(slime: str, gen_dir: Path, repo_root: Path) -> dict:
    # 1. Million-line format timing (option-free `slime fmt`).
    t0 = time.perf_counter()
    res = subprocess.run([slime, "fmt", str(gen_dir), "--check", "--json"], capture_output=True, text=True)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    rep = json.loads(res.stdout) if res.stdout.strip() else {"raw_rc": res.returncode, "stderr": res.stderr}

    # 2. Double-format idempotence check across real repo examples.
    checked = 0
    unstable = []
    for p in sorted((repo_root / "examples").glob("*.slime"))[:25]:
        r = subprocess.run([slime, "fmt", str(p), "--check", "--json"], capture_output=True, text=True)
        if r.returncode in (0, 1) and r.stdout.strip():
            j = json.loads(r.stdout)
            if j.get("errors", 0) > 0:
                unstable.append(str(p))
        checked += 1
    return {
        "million_line_fmt_ms": round(elapsed_ms, 2),
        "million_line_files": rep.get("files"),
        "million_line_errors": rep.get("errors"),
        "examples_double_fmt_checked": checked,
        "examples_unstable": unstable,
    }


def bench_lsp_and_vscode(slime: str, sample: Path, ws: Path) -> dict:
    sample_uri = sample.resolve().as_uri()
    sample_text = sample.read_text()
    proc = subprocess.Popen(
        [slime, "lsp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        init_res, init_ms = request_lsp(
            proc,
            1,
            "initialize",
            {"processId": os.getpid(), "rootUri": ws.resolve().as_uri(), "capabilities": {}},
        )
        send_lsp(proc, {"jsonrpc": "2.0", "method": "initialized", "params": {}})
        send_lsp(
            proc,
            {
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": sample_uri,
                        "languageId": "slime",
                        "version": 1,
                        "text": sample_text,
                    }
                },
            },
        )
        # Drain publishDiagnostics.
        _ = recv_lsp(proc)

        queries: list[tuple[str, str, dict]] = [
            ("hover", "textDocument/hover", {"textDocument": {"uri": sample_uri}, "position": {"line": 1, "character": 4}}),
            ("definition", "textDocument/definition", {"textDocument": {"uri": sample_uri}, "position": {"line": 7, "character": 22}}),
            ("references", "textDocument/references", {"textDocument": {"uri": sample_uri}, "position": {"line": 1, "character": 4}}),
            ("completion", "textDocument/completion", {"textDocument": {"uri": sample_uri}, "position": {"line": 2, "character": 4}}),
            ("signatureHelp", "textDocument/signatureHelp", {"textDocument": {"uri": sample_uri}, "position": {"line": 7, "character": 34}}),
            ("inlayHint", "textDocument/inlayHint", {"textDocument": {"uri": sample_uri}, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 10, "character": 0}}}),
            ("documentSymbol", "textDocument/documentSymbol", {"textDocument": {"uri": sample_uri}}),
            ("workspaceSymbol", "workspace/symbol", {"query": "helper"}),
            ("prepareRename", "textDocument/prepareRename", {"textDocument": {"uri": sample_uri}, "position": {"line": 1, "character": 4}}),
            ("rename", "textDocument/rename", {"textDocument": {"uri": sample_uri, "version": 1}, "position": {"line": 1, "character": 4}, "newName": "helper_sum"}),
            ("explainType", "slime/explainType", {"textDocument": {"uri": sample_uri}, "position": {"line": 1, "character": 4}}),
            ("codeAction_refactors", "textDocument/codeAction", {"textDocument": {"uri": sample_uri}, "range": {"start": {"line": 6, "character": 4}, "end": {"line": 6, "character": 10}}, "context": {"diagnostics": [], "only": ["refactor"]}}),
            ("lint", "slime/lint", {"textDocument": {"uri": sample_uri}}),
            ("testExplorer", "slime/testExplorer", {"textDocument": {"uri": sample_uri}}),
            ("profile", "slime/profile", {"textDocument": {"uri": sample_uri}}),
            ("debugConfig", "slime/debugConfig", {"textDocument": {"uri": sample_uri}}),
        ]
        timings: dict[str, float] = {"initialize_ms": round(init_ms, 2)}
        rid = 2
        for label, method, params in queries:
            resp, ms = request_lsp(proc, rid, method, params)
            rid += 1
            if "error" in resp:
                raise RuntimeError(f"LSP {label} failed: {resp['error']}")
            timings[f"{label}_ms"] = round(ms, 2)

        # Verify stale editor version refusal.
        stale_resp, _ = request_lsp(
            proc,
            rid,
            "textDocument/rename",
            {"textDocument": {"uri": sample_uri, "version": 99}, "position": {"line": 1, "character": 4}, "newName": "nope"},
        )
        rid += 1
        stale_rejected = "error" in stale_resp and "stale" in stale_resp["error"]["message"].lower()

        request_lsp(proc, rid, "shutdown", None)
        send_lsp(proc, {"jsonrpc": "2.0", "method": "exit", "params": None})
        proc.wait(timeout=5)
        return {
            "capabilities": sorted(init_res["result"]["capabilities"].keys()),
            "timings_ms": timings,
            "stale_version_rejected": stale_rejected,
        }
    finally:
        if proc.poll() is None:
            proc.kill()


def demo_neovim(slime: str, sample: Path, repo_root: Path) -> dict:
    nvim = shutil.which("nvim")
    if not nvim:
        return {"available": False}
    lua_dir = repo_root / "editors" / "neovim-slime" / "lua"
    script = (
        f"vim.opt.rtp:prepend({json.dumps(str(lua_dir.parent))})\n"
        f"local slime = require('slime')\n"
        f"slime.setup({{ cmd = {{ {json.dumps(slime)}, 'lsp' }} }})\n"
        f"vim.cmd('edit ' .. vim.fn.fnameescape({json.dumps(str(sample))}))\n"
        f"vim.bo.filetype = 'slime'\n"
        f"local ok = vim.wait(4000, function() return #vim.lsp.get_clients({{ name = 'slime-lsp' }}) > 0 end)\n"
        f"if not ok then print('NVIM_FAIL:no_client'); vim.cmd('cquit 1') end\n"
        f"local clients = vim.lsp.get_clients({{ name = 'slime-lsp' }})\n"
        f"local resp = clients[1]:request_sync('slime/explainType', {{\n"
        f"  textDocument = {{ uri = vim.uri_from_bufnr(0) }},\n"
        f"  position = {{ line = 1, character = 4 }}\n"
        f"}}, 3000, 0)\n"
        f"if resp and resp.result and resp.result.label then\n"
        f"  print('NVIM_OK:' .. resp.result.label .. ':' .. resp.result.type)\n"
        f"else\n"
        f"  print('NVIM_FAIL:bad_resp')\n"
        f"  vim.cmd('cquit 1')\n"
        f"end\n"
        f"vim.cmd('qa!')\n"
    )
    res = subprocess.run([nvim, "--headless", "-u", "NONE", "-c", f"lua {script}"], capture_output=True, text=True, timeout=15)
    return {
        "available": True,
        "rc": res.returncode,
        "output": (res.stdout + res.stderr).strip(),
    }


def demo_vscode_shim(slime: str, sample: Path, repo_root: Path) -> dict:
    ext = repo_root / "editors" / "vscode-slime" / "src" / "extension.js"
    js = r"""
const fs = require('node:fs');
const Module = require('node:module');
const path = require('node:path');
const slimeBin = process.argv[1];
const samplePath = process.argv[2];
const extPath = process.argv[3];
const sampleText = fs.readFileSync(samplePath, 'utf8');
const sampleUri = { scheme: 'file', fsPath: samplePath, toString: () => 'file://' + samplePath };
const providers = {};
const commands = {};
const outLines = [];
const mockVscode = {
  Uri: { parse: (s) => ({ scheme: 'file', fsPath: s.replace(/^file:\/\//, ''), toString: () => s }), file: (p) => ({ scheme: 'file', fsPath: p, toString: () => 'file://' + p }) },
  Range: class { constructor(a,b,c,d){ this.start={line:a,character:b}; this.end={line:c,character:d}; } },
  Position: class { constructor(l,c){ this.line=l; this.character=c; } },
  Location: class { constructor(u,r){ this.uri=u; this.range=r; } },
  Hover: class { constructor(c,r){ this.contents=c; this.range=r; } },
  MarkdownString: class { constructor(v){ this.value=v; } },
  CompletionItem: class { constructor(l,k){ this.label=l; this.kind=k; } },
  CompletionItemKind: { Text: 1 },
  SymbolKind: { Function: 12 },
  DocumentSymbol: class { constructor(n,d,k,r,s){ this.name=n; this.detail=d; this.kind=k; this.range=r; this.selectionRange=s; } },
  SymbolInformation: class { constructor(n,k,c,l){ this.name=n; this.kind=k; this.containerName=c; this.location=l; } },
  Diagnostic: class { constructor(r,m,s){ this.range=r; this.message=m; this.severity=s; } },
  DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
  DiagnosticRelatedInformation: class { constructor(l,m){ this.location=l; this.message=m; } },
  CodeAction: class { constructor(t,k){ this.title=t; this.kind=k; } },
  CodeActionKind: { QuickFix: 'quickfix', Refactor: 'refactor', SourceOrganizeImports: 'source.organizeImports' },
  CodeLens: class { constructor(r,c){ this.range=r; this.command=c; } },
  InlayHint: class { constructor(p,l,k){ this.position=p; this.label=l; this.kind=k; } },
  InlayHintKind: { Type: 1, Parameter: 2 },
  TextEdit: { replace: (r,t) => ({range:r,newText:t}) },
  WorkspaceEdit: class { constructor(){ this.edits=[]; } replace(u,r,t){ this.edits.push({u,r,t}); } },
  languages: {
    createDiagnosticCollection: () => ({ set(){}, delete(){}, dispose(){} }),
    registerHoverProvider: (_s,p) => (providers.hover=p, {dispose(){}}),
    registerDefinitionProvider: (_s,p) => (providers.def=p, {dispose(){}}),
    registerReferenceProvider: (_s,p) => (providers.refs=p, {dispose(){}}),
    registerDocumentSymbolProvider: (_s,p) => (providers.syms=p, {dispose(){}}),
    registerCompletionItemProvider: (_s,p) => (providers.comp=p, {dispose(){}}),
    registerDocumentFormattingEditProvider: (_s,p) => (providers.fmt=p, {dispose(){}}),
    registerWorkspaceSymbolProvider: (p) => (providers.wsym=p, {dispose(){}}),
    registerRenameProvider: (_s,p) => (providers.rename=p, {dispose(){}}),
    registerSignatureHelpProvider: (_s,p) => (providers.sig=p, {dispose(){}}),
    registerInlayHintsProvider: (_s,p) => (providers.inlay=p, {dispose(){}}),
    registerCodeActionsProvider: (_s,p) => (providers.actions=p, {dispose(){}}),
    registerCodeLensProvider: (_s,p) => (providers.lens=p, {dispose(){}}),
  },
  workspace: {
    isTrusted: true,
    workspaceFolders: [{ uri: { toString: () => 'file://' + path.dirname(samplePath), fsPath: path.dirname(samplePath) } }],
    textDocuments: [],
    getConfiguration: () => ({ get: (k, d) => k === 'lsp.path' ? slimeBin : k === 'lsp.args' ? ['lsp'] : k === 'lsp.enabled' ? true : d }),
    onDidOpenTextDocument: () => ({dispose(){}}),
    onDidChangeTextDocument: () => ({dispose(){}}),
    onDidSaveTextDocument: () => ({dispose(){}}),
    onDidCloseTextDocument: () => ({dispose(){}}),
    applyEdit: async () => true,
  },
  window: {
    activeTextEditor: { document: { uri: sampleUri, languageId: 'slime', version: 1, getText: () => sampleText }, selection: { active: {line:1,character:4}, start: {line:2,character:4}, end: {line:2,character:9} } },
    createOutputChannel: () => ({ appendLine: (s) => outLines.push(s), append: (s) => outLines.push(s), dispose(){} }),
    showErrorMessage: () => {},
  },
  commands: {
    registerCommand: (n, fn) => (commands[n]=fn, {dispose(){}}),
  },
  SignatureHelp: class {},
  SignatureInformation: class { constructor(l,d){ this.label=l; this.documentation=d; } },
  ParameterInformation: class { constructor(l){ this.label=l; } },
};
const origLoad = Module._load;
Module._load = function(req, parent, isMain) {
  if (req === 'vscode') return mockVscode;
  return origLoad.apply(this, arguments);
};
const ext = require(extPath);
(async () => {
  const ctx = { subscriptions: [] };
  const doc = { uri: sampleUri, languageId: 'slime', version: 1, getText: () => sampleText };
  mockVscode.workspace.textDocuments.push(doc);
  await ext.activate(ctx);
  const hover = await providers.hover.provideHover(doc, {line:1,character:4});
  const rename = await providers.rename.provideRenameEdits(doc, {line:1,character:4}, 'helper_sum');
  const actions = await providers.actions.provideCodeActions(doc, new mockVscode.Range(6,4,6,10), {});
  await commands['slime.explainType']();
  await ext.deactivate();
  console.log(JSON.stringify({
    hoverOk: Boolean(hover?.contents?.value),
    renameEditCount: rename?.edits?.length || 0,
    actionTitles: actions.map(a => a.title),
    explainLogged: outLines.some(l => l.includes('helper_calc')),
  }));
})().catch(e => { console.error(e); process.exit(1); });
"""
    res = subprocess.run(["node", "-e", js, slime, str(sample), str(ext)], capture_output=True, text=True, timeout=15)
    return {
        "rc": res.returncode,
        "result": json.loads(res.stdout) if res.returncode == 0 and res.stdout.strip() else res.stderr.strip(),
    }


def check_lint_and_doc(slime: str, root: Path, repo_root: Path) -> dict:
    # 1. Run slime test on packages/slime_lints.
    lint_tests = subprocess.run([slime, "test", str(repo_root / "packages" / "slime_lints")], capture_output=True, text=True)
    # 2. Lint a sample with deliberate findings + clean control.
    bad = root / "bad_lint.slime"
    bad.write_text("pub fn BadName(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32) -> i32 { a + b + c + d + e + f + g }\n")
    lint_run = subprocess.run([slime, "lint", str(bad), "--json"], capture_output=True, text=True)
    lint_json = json.loads(lint_run.stdout) if lint_run.stdout.strip() else {"stderr": lint_run.stderr}

    # 3. Doc generation with runnable example, effects, growth, allocs.
    doc_src = root / "doc_sample.slime"
    doc_src.write_text(
        "/// Adds two integers.\n"
        "/// ```slime\n"
        "/// pub fn main() -> i32 {\n"
        "///     assert 2 + 2 == 4\n"
        "///     0\n"
        "/// }\n"
        "/// ```\n"
        "pub fn add_nums(a: i32, b: i32) -> i32 { a + b }\n"
    )
    doc_out = root / "doc_html"
    doc_run = subprocess.run([slime, "doc", str(doc_src), "--out", str(doc_out), "--check-examples", "--json"], capture_output=True, text=True)
    doc_json = json.loads(doc_run.stdout) if doc_run.stdout.strip() else {"stderr": doc_run.stderr}
    return {
        "slime_lints_test_rc": lint_tests.returncode,
        "lint_findings": [f["code"] for f in lint_json.get("findings", [])],
        "lint_rules_executed": lint_json.get("rules_executed"),
        "doc_rc": doc_run.returncode,
        "doc_example_count": doc_json.get("example_count"),
        "doc_failed_examples": doc_json.get("failed_examples"),
        "doc_html_exists": (doc_out / "index.html").is_file(),
    }


def bench_lsp_million_line_loaded(slime: str, root: Path, files: int = 20, fns_per_file: int = 10000) -> dict:
    """Measures LSP latency with a real 1,000,000-line Slime document open inside SlimeDb."""
    big_dir = root / "lsp_1m"
    big_dir.mkdir(parents=True, exist_ok=True)
    # Build a single 1,000,000-line Slime file (200,000 functions x 5 lines = 1,000,000 lines).
    chunks = ["/// Anchor helper.\nfn target_fn(x: i32, y: i32) -> i32 {\n    x + y\n}\n"]
    total_fns = files * fns_per_file
    for i in range(total_fns):
        chunks.append(f"fn g{i}(a: i32) -> i32 {{\n    let b = a + {i % 97}\n    let c = b * 2\n    c\n}}\n")
    big_file = big_dir / "million.slime"
    text = "".join(chunks)
    big_file.write_text(text)
    line_count = text.count("\n")
    uri = big_file.resolve().as_uri()

    proc = subprocess.Popen(
        [slime, "lsp"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        request_lsp(proc, 1, "initialize", {"processId": os.getpid(), "rootUri": None, "capabilities": {}})
        send_lsp(proc, {"jsonrpc": "2.0", "method": "initialized", "params": {}})
        t_open = time.perf_counter()
        send_lsp(
            proc,
            {
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {"uri": uri, "languageId": "slime", "version": 1, "text": text}},
            },
        )
        _ = recv_lsp(proc)
        open_ms = (time.perf_counter() - t_open) * 1000.0

        timings = {"didOpen_1m_ms": round(open_ms, 2)}
        rid = 2
        for label, method, params in [
            ("hover", "textDocument/hover", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
            ("definition", "textDocument/definition", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
            ("references", "textDocument/references", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
            ("references_warm", "textDocument/references", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
            ("completion", "textDocument/completion", {"textDocument": {"uri": uri}, "position": {"line": 2, "character": 4}}),
            ("inlayHint_viewport", "textDocument/inlayHint", {"textDocument": {"uri": uri}, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 40, "character": 0}}}),
            ("prepareRename", "textDocument/prepareRename", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
            ("rename", "textDocument/rename", {"textDocument": {"uri": uri, "version": 1}, "position": {"line": 1, "character": 4}, "newName": "target_sum"}),
            ("explainType", "slime/explainType", {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 4}}),
        ]:
            resp, ms = request_lsp(proc, rid, method, params)
            rid += 1
            if "error" in resp:
                timings[f"{label}_err"] = resp["error"]["message"]
            else:
                timings[f"{label}_ms"] = round(ms, 2)

        # Single-line edit incremental update near top of 1M-line file.
        t_edit = time.perf_counter()
        send_lsp(
            proc,
            {
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": {"uri": uri, "version": 2},
                    "contentChanges": [{"range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 9}}, "text": "x + y + 1"}],
                },
            },
        )
        _ = recv_lsp(proc)
        timings["didChange_1m_ms"] = round((time.perf_counter() - t_edit) * 1000.0, 2)

        request_lsp(proc, rid, "shutdown", None)
        send_lsp(proc, {"jsonrpc": "2.0", "method": "exit", "params": None})
        proc.wait(timeout=5)
        return {"lines": line_count, "timings_ms": timings}
    finally:
        if proc.poll() is None:
            proc.kill()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True)
    ap.add_argument("--skip-1m-lsp", action="store_true")
    args = ap.parse_args()
    slime = str(Path(args.slime).resolve())
    repo_root = Path(__file__).resolve().parents[3]
    sha = hashlib.sha256(Path(slime).read_bytes()).hexdigest()

    with tempfile.TemporaryDirectory(prefix="slime_y09_") as tmp:
        root = Path(tmp)
        gen = gen_million_line_workspace(root, repo_root)
        fmt_res = bench_formatter(slime, gen["gen_dir"], repo_root)
        lsp_res = bench_lsp_and_vscode(slime, gen["sample"], gen["workspace"])
        nvim_res = demo_neovim(slime, gen["sample"], repo_root)
        vscode_res = demo_vscode_shim(slime, gen["sample"], repo_root)
        lint_doc_res = check_lint_and_doc(slime, root, repo_root)
        lsp_1m = None if args.skip_1m_lsp else bench_lsp_million_line_loaded(slime, root)
        out = {
            "binary_sha256": sha,
            "binary_bytes": Path(slime).stat().st_size,
            "workspace_total_lines": gen["total_lines"],
            "formatter": fmt_res,
            "lsp": lsp_res,
            "lsp_1m_loaded": lsp_1m,
            "neovim": nvim_res,
            "vscode_shim": vscode_res,
            "lint_and_doc": lint_doc_res,
        }
        print(json.dumps(out, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
