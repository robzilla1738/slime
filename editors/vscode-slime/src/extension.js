"use strict";
/**
 * Zero-dependency VS Code LSP stdio client for Slime (`slime lsp` / `slime-lsp`).
 * Implements JSON-RPC `Content-Length` framing, lifecycle, diagnostics, hover,
 * definition, references, document symbols, completion, and formatting.
 */

const cp = require("node:child_process");
const vscode = require("vscode");

const MAX_MESSAGE_BYTES = 16 * 1024 * 1024;

class LspClient {
  constructor(command, args, output) {
    this.command = command;
    this.args = args;
    this.output = output;
    this.proc = null;
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.diagnostics = vscode.languages.createDiagnosticCollection("slime");
    this.disposed = false;
  }

  start(rootUri) {
    this.output.appendLine(`Starting Slime LSP: ${this.command} ${this.args.join(" ")}`);
    this.proc = cp.spawn(this.command, this.args, { stdio: ["pipe", "pipe", "pipe"] });
    this.proc.stdin.on("error", () => {});
    this.proc.stdout.on("data", (chunk) => this.#onData(chunk));
    this.proc.stderr.on("data", (chunk) => this.output.append(chunk.toString("utf8")));
    this.proc.on("error", (err) => {
      this.output.appendLine(`Slime LSP error: ${err.message}`);
      this.proc = null;
      this.#rejectAll(err);
    });
    this.proc.on("exit", (code, signal) => {
      this.output.appendLine(`Slime LSP exited (code=${code}, signal=${signal})`);
      this.#rejectAll(new Error(`LSP exited with code ${code}`));
      this.proc = null;
    });

    return this.request("initialize", {
      processId: process.pid,
      rootUri: rootUri || null,
      capabilities: {
        textDocument: {
          synchronization: { didSave: true },
          hover: { contentFormat: ["markdown", "plaintext"] },
          completion: { completionItem: { snippetSupport: false } },
          publishDiagnostics: {},
        },
      },
    }).then(() => {
      this.notify("initialized", {});
    });
  }

  #rejectAll(err) {
    for (const { reject } of this.pending.values()) reject(err);
    this.pending.clear();
  }

  #send(msg) {
    if (!this.proc || !this.proc.stdin.writable) return;
    const body = Buffer.from(JSON.stringify(msg), "utf8");
    const header = Buffer.from(`Content-Length: ${body.byteLength}\r\n\r\n`, "ascii");
    this.proc.stdin.write(header);
    this.proc.stdin.write(body);
  }

  request(method, params) {
    if (!this.proc) return Promise.resolve(null);
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.#send({ jsonrpc: "2.0", id, method, params });
    });
  }

  notify(method, params) {
    this.#send({ jsonrpc: "2.0", method, params });
  }

  #onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    while (true) {
      const sep = this.buffer.indexOf("\r\n\r\n");
      if (sep === -1) return;
      const headerStr = this.buffer.subarray(0, sep).toString("ascii");
      const m = /(?:^|\r\n)Content-Length:\s*(\d+)(?:\r\n|$)/i.exec(headerStr);
      if (!m) {
        this.output.appendLine(`Invalid LSP header: ${headerStr}`);
        this.buffer = this.buffer.subarray(sep + 4);
        continue;
      }
      const len = Number(m[1]);
      if (!Number.isSafeInteger(len) || len < 0 || len > MAX_MESSAGE_BYTES) {
        this.output.appendLine(`Rejected invalid LSP Content-Length: ${m[1]}`);
        this.buffer = Buffer.alloc(0);
        return;
      }
      const frameEnd = sep + 4 + len;
      if (this.buffer.byteLength < frameEnd) return;
      const raw = this.buffer.subarray(sep + 4, frameEnd).toString("utf8");
      this.buffer = this.buffer.subarray(frameEnd);
      try {
        this.#handleMessage(JSON.parse(raw));
      } catch (err) {
        this.output.appendLine(`Malformed LSP JSON: ${err.message}`);
      }
    }
  }

  #handleMessage(msg) {
    if (msg.id !== undefined && this.pending.has(msg.id)) {
      const { resolve, reject } = this.pending.get(msg.id);
      this.pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else resolve(msg.result);
      return;
    }
    if (msg.method === "textDocument/publishDiagnostics" && msg.params?.uri) {
      const uri = vscode.Uri.parse(msg.params.uri);
      const items = (msg.params.diagnostics || []).map((d) => {
        const range = toVsRange(d.range);
        const sev = toVsSeverity(d.severity);
        const diag = new vscode.Diagnostic(range, d.message || "", sev);
        if (d.code !== undefined) diag.code = d.code;
        diag.source = d.source || "slime";
        if (Array.isArray(d.relatedInformation) && d.relatedInformation.length > 0) {
          diag.relatedInformation = d.relatedInformation.map(
            (r) => new vscode.DiagnosticRelatedInformation(toLspLocation(r.location), r.message || "")
          );
        }
        return diag;
      });
      this.diagnostics.set(uri, items);
    }
  }

  async stop() {
    if (this.disposed) return;
    this.disposed = true;
    this.diagnostics.dispose();
    if (!this.proc) return;
    try {
      await Promise.race([
        this.request("shutdown", null),
        new Promise((r) => setTimeout(r, 1500)),
      ]);
      this.notify("exit", null);
    } catch {
      // Ignore shutdown races during deactivation.
    }
    if (this.proc) {
      this.proc.kill();
      this.proc = null;
    }
  }
}

function toVsRange(r) {
  if (!r || !r.start || !r.end) return new vscode.Range(0, 0, 0, 0);
  return new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
}

function toVsSeverity(sev) {
  switch (sev) {
    case 1: return vscode.DiagnosticSeverity.Error;
    case 2: return vscode.DiagnosticSeverity.Warning;
    case 3: return vscode.DiagnosticSeverity.Information;
    case 4: return vscode.DiagnosticSeverity.Hint;
    default: return vscode.DiagnosticSeverity.Error;
  }
}

function toLspPos(pos) {
  return { line: pos.line, character: pos.character };
}

function toLspLocation(loc) {
  return new vscode.Location(vscode.Uri.parse(loc.uri), toVsRange(loc.range));
}

function toWorkspaceEdit(edit) {
  const wsEdit = new vscode.WorkspaceEdit();
  if (!edit) return wsEdit;
  if (Array.isArray(edit.documentChanges)) {
    for (const dc of edit.documentChanges) {
      const uri = vscode.Uri.parse(dc.textDocument.uri);
      for (const e of dc.edits || []) {
        wsEdit.replace(uri, toVsRange(e.range), e.newText);
      }
    }
    return wsEdit;
  }
  if (edit.changes) {
    for (const [uriStr, edits] of Object.entries(edit.changes)) {
      const uri = vscode.Uri.parse(uriStr);
      for (const e of edits || []) {
        wsEdit.replace(uri, toVsRange(e.range), e.newText);
      }
    }
  }
  return wsEdit;
}

function toVsSymbols(items) {
  return (items || []).map((s) => {
    const sym = new vscode.DocumentSymbol(
      s.name,
      s.detail || "",
      s.kind || vscode.SymbolKind.Function,
      toVsRange(s.range),
      toVsRange(s.selectionRange || s.range)
    );
    if (Array.isArray(s.children) && s.children.length > 0) {
      sym.children = toVsSymbols(s.children);
    }
    return sym;
  });
}

let activeClient = null;

async function activate(context) {
  context.subscriptions.push(vscode.commands.registerCommand("slime.reviewChange", async () => {
    if (!vscode.workspace.isTrusted) return;
    try {
      await require("./review").review(vscode);
    } catch (e) {
      vscode.window.showErrorMessage(e.message);
    }
  }));
  context.subscriptions.push(vscode.commands.registerCommand("slime.inspectCase", async () => {
    if (!vscode.workspace.isTrusted) return;
    const [fixture] = await vscode.window.showOpenDialog({
      title: "Inspect recorded events without executing a program",
      filters: { Slime: ["slimecase"] }, canSelectMany: false, canSelectFiles: true
    }) || [];
    if (!fixture || fixture.scheme !== "file") return;
    const command = vscode.workspace.getConfiguration("slime").get("cli.path", "slime");
    try {
      const content = await require("./compare").inspect(command, fixture.fsPath);
      const doc = await vscode.workspace.openTextDocument({ language: "json", content });
      await vscode.window.showTextDocument(doc, vscode.ViewColumn.Beside);
    } catch (e) {
      vscode.window.showErrorMessage(e.message);
    }
  }));
  context.subscriptions.push(vscode.commands.registerCommand("slime.compareCase", async () => {
    const editor = vscode.window.activeTextEditor;
    if (!vscode.workspace.isTrusted || editor?.document.languageId !== "slime") return;
    const candidate = editor.document;
    if (candidate.isDirty || candidate.uri.scheme !== "file") {
      return vscode.window.showWarningMessage("Save the Slime file to disk before comparing.");
    }
    const choose = (title, ext) => vscode.window.showOpenDialog({
      title, filters: { Slime: [ext] }, canSelectMany: false, canSelectFiles: true
    });
    const [base] = await choose("Select the original Slime file", "slime") || [];
    if (!base) return;
    const [fixture] = await choose("Select an ordered observation case", "case") || [];
    if (!fixture || candidate.isDirty) return;
    const command = vscode.workspace.getConfiguration("slime").get("cli.path", "slime");
    const version = candidate.version;
    try {
      const report = await require("./compare").compare(command, base.fsPath, candidate.uri.fsPath, fixture.fsPath);
      if (candidate.isDirty || candidate.version !== version) {
        return vscode.window.showWarningMessage("Candidate changed during comparison. Run again.");
      }
      const doc = await vscode.workspace.openTextDocument({
        language: "json", content: JSON.stringify(report, null, 2)
      });
      await vscode.window.showTextDocument(doc, vscode.ViewColumn.Beside);
    } catch (e) {
      vscode.window.showErrorMessage(e.message);
    }
  }));
  context.subscriptions.push(vscode.commands.registerCommand("slime.newProject", async () => {
    if (!vscode.workspace.isTrusted) return;
    const onboarding = require("./onboarding");
    const command = vscode.workspace.getConfiguration("slime").get("cli.path", "slime");
    const wsDir = vscode.workspace.workspaceFolders?.[0]?.uri?.fsPath;
    const loaded = onboarding.loadCatalog(wsDir, command);
    const items = (loaded?.catalog?.starters || [
      { id: "app", label: "Starter: App", summary: "Minimal native/web app with tests." },
      { id: "game", label: "Starter: Game (CPU+GPU)", summary: "SoA table<Particle>, @gpu shaders, @step." },
      { id: "lib", label: "Starter: Library (WASM/C ABI)", summary: "Embeddable @export library." },
      { id: "service", label: "Starter: Service (Rewind/Proof)", summary: "Offline-replayable service + contract." },
    ]).map((s) => ({ label: s.id, description: s.label, detail: s.summary }));
    const pick = await vscode.window.showQuickPick(items, { placeHolder: "Choose a Slime starter template" });
    if (!pick) return;
    const name = await vscode.window.showInputBox({ prompt: "New project directory name", value: `my_${pick.label}` });
    if (!name) return;
    const [dest] = await vscode.window.showOpenDialog({
      title: "Select parent folder for new Slime project",
      canSelectFiles: false, canSelectFolders: true, canSelectMany: false
    }) || [];
    if (!dest) return;
    try {
      const created = await onboarding.scaffoldStarter(command, dest.fsPath, name.trim(), pick.label);
      vscode.window.showInformationMessage(`Created Slime project at ${created}`);
      await vscode.commands.executeCommand("vscode.openFolder", vscode.Uri.file(created), true);
    } catch (e) {
      vscode.window.showErrorMessage(e.message);
    }
  }));
  context.subscriptions.push(vscode.commands.registerCommand("slime.openExample", async () => {
    if (!vscode.workspace.isTrusted) return;
    const onboarding = require("./onboarding");
    const command = vscode.workspace.getConfiguration("slime").get("cli.path", "slime");
    const wsDir = vscode.workspace.workspaceFolders?.[0]?.uri?.fsPath;
    const loaded = onboarding.loadCatalog(wsDir, command);
    if (!loaded) {
      return vscode.window.showWarningMessage("Could not locate onboarding/catalog.json in workspace or extension.");
    }
    const entries = [
      ...loaded.catalog.starters.map((s) => ({ ...s, kindLabel: "Starter" })),
      ...loaded.catalog.examples.map((e) => ({ ...e, kindLabel: "Example" })),
    ];
    const pick = await vscode.window.showQuickPick(
      entries.map((e) => ({ label: e.label, description: `${e.kindLabel} · ${e.id}`, detail: e.summary, entry: e })),
      { placeHolder: "Open a shared Slime starter or example" }
    );
    if (!pick) return;
    const srcPath = require("node:path").join(loaded.root, pick.entry.source);
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(srcPath));
    await vscode.window.showTextDocument(doc);
    if (Array.isArray(pick.entry.inputs) && pick.entry.inputs.length > 0) {
      const inpPath = require("node:path").join(loaded.root, pick.entry.inputs[0].file);
      const inpDoc = await vscode.workspace.openTextDocument(vscode.Uri.file(inpPath));
      await vscode.window.showTextDocument(inpDoc, vscode.ViewColumn.Beside);
    }
  }));
  context.subscriptions.push(vscode.commands.registerCommand("slime.explainError", async () => {
    const onboarding = require("./onboarding");
    const command = vscode.workspace.getConfiguration("slime").get("cli.path", "slime");
    const code = await vscode.window.showInputBox({
      prompt: "Enter a Slime error code (e.g. E0404) or topic (e.g. ownership)",
      value: "E0404"
    });
    if (!code) return;
    try {
      const info = await onboarding.explainCode(command, code);
      const doc = await vscode.workspace.openTextDocument({
        language: "markdown",
        content: onboarding.formatExplanationMarkdown(info),
      });
      await vscode.window.showTextDocument(doc, vscode.ViewColumn.Beside);
    } catch (e) {
      vscode.window.showErrorMessage(e.message);
    }
  }));
  const cfg = vscode.workspace.getConfiguration("slime");
  if (!cfg.get("lsp.enabled", true)) return;

  const output = vscode.window.createOutputChannel("Slime Language Server");
  const command = cfg.get("lsp.path", "slime");
  const args = cfg.get("lsp.args", ["lsp"]);
  const client = new LspClient(command, Array.isArray(args) ? args : ["lsp"], output);
  activeClient = client;

  const rootUri = vscode.workspace.workspaceFolders?.[0]?.uri?.toString() || null;
  try {
    await client.start(rootUri);
  } catch (err) {
    output.appendLine(`Failed to initialize Slime LSP: ${err.message}`);
  }

  const isSlime = (doc) => doc && doc.languageId === "slime";
  const openDoc = (doc) => {
    if (!isSlime(doc)) return;
    client.notify("textDocument/didOpen", {
      textDocument: { uri: doc.uri.toString(), languageId: "slime", version: doc.version, text: doc.getText() },
    });
  };
  for (const doc of vscode.workspace.textDocuments) openDoc(doc);

  const selector = { language: "slime", scheme: "file" };
  context.subscriptions.push(
    output,
    vscode.workspace.onDidOpenTextDocument(openDoc),
    vscode.workspace.onDidChangeTextDocument((ev) => {
      if (!isSlime(ev.document)) return;
      client.notify("textDocument/didChange", {
        textDocument: { uri: ev.document.uri.toString(), version: ev.document.version },
        contentChanges: ev.contentChanges.map((c) => ({ range: { start: toLspPos(c.range.start), end: toLspPos(c.range.end) }, text: c.text })),
      });
    }),
    vscode.workspace.onDidSaveTextDocument((doc) => {
      if (isSlime(doc)) client.notify("textDocument/didSave", { textDocument: { uri: doc.uri.toString() } });
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (!isSlime(doc)) return;
      client.notify("textDocument/didClose", { textDocument: { uri: doc.uri.toString() } });
      client.diagnostics.delete(doc.uri);
    }),
    vscode.languages.registerHoverProvider(selector, {
      async provideHover(doc, pos) {
        const res = await client.request("textDocument/hover", { textDocument: { uri: doc.uri.toString() }, position: toLspPos(pos) });
        if (!res?.contents) return null;
        const text = typeof res.contents === "string" ? res.contents : res.contents.value || "";
        return new vscode.Hover(new vscode.MarkdownString(text), res.range ? toVsRange(res.range) : undefined);
      },
    }),
    vscode.languages.registerDefinitionProvider(selector, {
      async provideDefinition(doc, pos) {
        const res = await client.request("textDocument/definition", { textDocument: { uri: doc.uri.toString() }, position: toLspPos(pos) });
        if (!res) return null;
        return Array.isArray(res) ? res.map(toLspLocation) : toLspLocation(res);
      },
    }),
    vscode.languages.registerReferenceProvider(selector, {
      async provideReferences(doc, pos, ctx) {
        const res = await client.request("textDocument/references", {
          textDocument: { uri: doc.uri.toString() },
          position: toLspPos(pos),
          context: { includeDeclaration: Boolean(ctx.includeDeclaration) },
        });
        return Array.isArray(res) ? res.map(toLspLocation) : [];
      },
    }),
    vscode.languages.registerDocumentSymbolProvider(selector, {
      async provideDocumentSymbols(doc) {
        const res = await client.request("textDocument/documentSymbol", { textDocument: { uri: doc.uri.toString() } });
        return toVsSymbols(res);
      },
    }),
    vscode.languages.registerCompletionItemProvider(selector, {
      async provideCompletionItems(doc, pos) {
        const res = await client.request("textDocument/completion", { textDocument: { uri: doc.uri.toString() }, position: toLspPos(pos) });
        const list = Array.isArray(res) ? res : res?.items || [];
        return list.map((it) => {
          const ci = new vscode.CompletionItem(it.label, it.kind || vscode.CompletionItemKind.Text);
          if (it.detail) ci.detail = it.detail;
          if (it.documentation) ci.documentation = typeof it.documentation === "string" ? it.documentation : it.documentation.value;
          return ci;
        });
      },
    }, ".", "@"),
    vscode.languages.registerDocumentFormattingEditProvider(selector, {
      async provideDocumentFormattingEdits(doc, options) {
        const res = await client.request("textDocument/formatting", {
          textDocument: { uri: doc.uri.toString() },
          options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces },
        });
        return (res || []).map((e) => vscode.TextEdit.replace(toVsRange(e.range), e.newText));
      },
    }),
    vscode.languages.registerWorkspaceSymbolProvider({
      async provideWorkspaceSymbols(query) {
        const res = await client.request("workspace/symbol", { query: query || "" });
        return (res || []).map(
          (s) => new vscode.SymbolInformation(s.name, s.kind || vscode.SymbolKind.Function, s.containerName || "", toLspLocation(s.location))
        );
      },
    }),
    vscode.languages.registerRenameProvider(selector, {
      async prepareRename(doc, pos) {
        const res = await client.request("textDocument/prepareRename", {
          textDocument: { uri: doc.uri.toString() },
          position: toLspPos(pos),
        });
        if (!res?.range) return null;
        return { range: toVsRange(res.range), placeholder: res.placeholder || "" };
      },
      async provideRenameEdits(doc, pos, newName) {
        const res = await client.request("textDocument/rename", {
          textDocument: { uri: doc.uri.toString(), version: doc.version },
          position: toLspPos(pos),
          expectedVersion: doc.version,
          newName,
        });
        return toWorkspaceEdit(res);
      },
    }),
    vscode.languages.registerSignatureHelpProvider(selector, {
      async provideSignatureHelp(doc, pos) {
        const res = await client.request("textDocument/signatureHelp", {
          textDocument: { uri: doc.uri.toString() },
          position: toLspPos(pos),
        });
        if (!res?.signatures?.length) return null;
        const help = new vscode.SignatureHelp();
        help.activeSignature = res.activeSignature || 0;
        help.activeParameter = res.activeParameter || 0;
        help.signatures = res.signatures.map((s) => {
          const info = new vscode.SignatureInformation(s.label, s.documentation || "");
          info.parameters = (s.parameters || []).map((p) => new vscode.ParameterInformation(p.label));
          return info;
        });
        return help;
      },
    }, "(", ","),
    vscode.languages.registerInlayHintsProvider(selector, {
      async provideInlayHints(doc, range) {
        const res = await client.request("textDocument/inlayHint", {
          textDocument: { uri: doc.uri.toString() },
          range: { start: toLspPos(range.start), end: toLspPos(range.end) },
        });
        return (res || []).map((h) => {
          const hint = new vscode.InlayHint(
            new vscode.Position(h.position.line, h.position.character),
            h.label,
            h.kind === 2 ? vscode.InlayHintKind.Parameter : vscode.InlayHintKind.Type
          );
          hint.paddingRight = Boolean(h.paddingRight);
          return hint;
        });
      },
    }),
    vscode.languages.registerCodeActionsProvider(selector, {
      async provideCodeActions(doc, range, ctx) {
        const res = await client.request("textDocument/codeAction", {
          textDocument: { uri: doc.uri.toString() },
          range: { start: toLspPos(range.start), end: toLspPos(range.end) },
          context: {
            diagnostics: [],
            only: ctx.only ? [ctx.only.value] : undefined,
          },
        });
        return (res || []).map((a) => {
          const kind = a.kind === "source.organizeImports"
            ? vscode.CodeActionKind.SourceOrganizeImports
            : a.kind && a.kind.startsWith("refactor")
              ? vscode.CodeActionKind.Refactor
              : vscode.CodeActionKind.QuickFix;
          const action = new vscode.CodeAction(a.title, kind);
          action.isPreferred = Boolean(a.isPreferred);
          if (a.edit) action.edit = toWorkspaceEdit(a.edit);
          return action;
        });
      },
    }),
    vscode.languages.registerCodeLensProvider(selector, {
      async provideCodeLenses(doc) {
        const res = await client.request("textDocument/codeLens", {
          textDocument: { uri: doc.uri.toString() },
        });
        return (res || []).map((l) => new vscode.CodeLens(toVsRange(l.range), l.command));
      },
    }),
    vscode.commands.registerCommand("slime.explainType", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/explainType", {
        textDocument: { uri: ed.document.uri.toString() },
        position: toLspPos(ed.selection.active),
      });
      if (res) output.appendLine(JSON.stringify(res, null, 2));
    }),
    vscode.commands.registerCommand("slime.organizeImports", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/refactorPreview", {
        textDocument: { uri: ed.document.uri.toString() },
        kind: "organize-imports",
        expectedVersions: { [ed.document.uri.toString()]: ed.document.version },
      });
      if (res?.edit) await vscode.workspace.applyEdit(toWorkspaceEdit(res.edit));
    }),
    vscode.commands.registerCommand("slime.extractFunction", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const name = await vscode.window.showInputBox({ prompt: "New function name", value: "extracted_fn" });
      if (!name) return;
      const res = await client.request("slime/refactorPreview", {
        textDocument: { uri: ed.document.uri.toString() },
        kind: "extract-fn",
        name,
        range: { start: toLspPos(ed.selection.start), end: toLspPos(ed.selection.end) },
        expectedVersions: { [ed.document.uri.toString()]: ed.document.version },
      });
      if (res?.edit) await vscode.workspace.applyEdit(toWorkspaceEdit(res.edit));
    }),
    vscode.commands.registerCommand("slime.inline", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/refactorPreview", {
        textDocument: { uri: ed.document.uri.toString() },
        kind: "inline",
        position: toLspPos(ed.selection.active),
        expectedVersions: { [ed.document.uri.toString()]: ed.document.version },
      });
      if (res?.edit) await vscode.workspace.applyEdit(toWorkspaceEdit(res.edit));
    }),
    vscode.commands.registerCommand("slime.addMatchArms", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/refactorPreview", {
        textDocument: { uri: ed.document.uri.toString() },
        kind: "add-match-arms",
        position: toLspPos(ed.selection.active),
        expectedVersions: { [ed.document.uri.toString()]: ed.document.version },
      });
      if (res?.edit) await vscode.workspace.applyEdit(toWorkspaceEdit(res.edit));
    }),
    vscode.commands.registerCommand("slime.lint", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/lint", { textDocument: { uri: ed.document.uri.toString() } });
      if (res) output.appendLine(JSON.stringify(res, null, 2));
    }),
    vscode.commands.registerCommand("slime.testExplorer", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/testExplorer", { textDocument: { uri: ed.document.uri.toString() } });
      if (res) output.appendLine(JSON.stringify(res, null, 2));
    }),
    vscode.commands.registerCommand("slime.profile", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const res = await client.request("slime/profile", { textDocument: { uri: ed.document.uri.toString() } });
      if (res) output.appendLine(JSON.stringify(res, null, 2));
    }),
    vscode.commands.registerCommand("slime.debug", async () => {
      const ed = vscode.window.activeTextEditor;
      if (!ed) return;
      const cfg = await client.request("slime/debugConfig", { textDocument: { uri: ed.document.uri.toString() } });
      if (cfg) output.appendLine(JSON.stringify(cfg, null, 2));
    }),
    { dispose: () => { client.stop(); } }
  );
}

async function deactivate() {
  if (activeClient) {
    await activeClient.stop();
    activeClient = null;
  }
}

module.exports = { activate, deactivate };
