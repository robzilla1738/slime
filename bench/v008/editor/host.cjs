"use strict";
// Extension-host runner. Select the candidate tree only so there is exactly
// one matching copy of each source. Never use an existing user profile.
const assert = require("node:assert/strict");
const { join, resolve } = require("node:path");
const vscode = require("vscode");

exports.run = async () => {
  const project = vscode.workspace.workspaceFolders[0].uri.fsPath;
  const cli = process.env.SLIME_TEST_BIN;
  const ext = vscode.extensions.getExtension("slime-lang.vscode-slime");
  assert(ext && cli);
  await ext.activate();
  assert((await vscode.commands.getCommands()).includes("slime.reviewChange"));
  const { compare } = require("../../../editors/vscode-slime/src/compare.js");
  const {
    choices,
    jump,
  } = require("../../../editors/vscode-slime/src/review.js");
  const root = join(project, "apps/slime_importer");
  const report = await compare(
    cli,
    resolve(project, "../old/apps/slime_importer"),
    root,
    resolve(project, "../../importer.case"),
  );
  const rows = choices(report).filter((r) => r.side === "after");
  const caller = rows.find(
    (r) => r.label === "apply_row" && r.detail.includes("uses changed"),
  );
  const record = rows.find(
    (r) => r.detail === "Record declaration in order_policy",
  );
  for (const [row, file, fragment] of [
    [caller, "main.slime", "fn apply_row"],
    [record, "lib.slime", "struct Order"],
  ]) {
    assert(row);
    const editor = await jump(vscode, row, vscode.Uri.file(root));
    assert(editor.document.uri.fsPath.endsWith(file));
    const line = editor.selection.start.line;
    assert.equal(line + 1, row.loc.line);
    const start = editor.document.offsetAt(editor.selection.start);
    assert(
      editor.document
        .getText()
        .slice(start, start + 64)
        .includes(fragment),
    );
  }
  await assert.rejects(
    jump(
      vscode,
      { ...caller, loc: { ...caller.loc, start_byte: -1 } },
      vscode.Uri.file(root),
    ),
    /Invalid source/,
  );
  console.log(
    "PASS extension activation, package caller, record declaration and malformed location",
  );
};
