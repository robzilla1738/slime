"use strict";

// Use native, keyboard-accessible pickers and a plain JSON document. A
// compiler label like pricing/lib.slime is logical, never an absolute path.
const { createHash } = require("node:crypto");
const path = require("node:path");
const { compare } = require("./compare");

function choices(report) {
  const impact = report.impact;
  const rows = [];
  const sources = {};
  for (const side of ["before", "after"]) {
    const files = new Map();
    for (const input of impact["inputs_" + side]?.sources ?? []) {
      files.set(input.file, files.has(input.file) ? null : input.sha256);
    }
    sources[side] = files;
  }
  const add = (side, label, loc, detail) => {
    if (!loc) return;
    const sha256 = sources[side].get(loc.file);
    if (!/^[a-f0-9]{64}$/.test(sha256)) return;
    const version = side === "after" ? "Candidate" : "Baseline";
    rows.push({
      label,
      description: version + " · " + loc.file + ":" + loc.line,
      detail,
      side,
      loc,
      sha256,
    });
  };
  for (const side of ["after", "before"]) {
    for (const row of impact["inputs_" + side]?.embedded ?? []) {
      if (!row.comparison || row.comparison === "unchanged") continue;
      add(
        side,
        "Embedded input",
        row.location,
        [report.target, row.comparison, row.bytes + " B", row.digest].join(" · "),
      );
    }
    for (const entry of impact.allocations ?? []) {
      const info = entry[side];
      const path = info?.first_unmatched_path;
      if (!path) continue;
      const chain = path.hops.map((hop) => hop.function).join(" → ");
      const detail = [report.target, "Potential allocation", path.kind, chain]
        .filter(Boolean)
        .join(" · ");
      for (const hop of path.hops) {
        add(side, hop.function, hop.location, detail);
      }
    }
    const abi = impact.abi_consumers?.[side];
    for (const u of abi?.changed_layout_users ?? []) {
      add(
        side,
        u.function,
        u.location,
        u.consumer + " uses changed " + u.provider + "." + u.record,
      );
      add(side, u.record, u.definition, "Record declaration in " + u.provider);
    }
    for (const edge of abi?.direct_calls ?? []) {
      const route = edge.consumer + " → " + edge.provider;
      add(side, edge.caller, edge.site, route + " · calls " + edge.callee);
      add(side, edge.callee, edge.definition, route + " · declaration");
    }
    for (const change of impact.changed) {
      const info = change[side];
      if (!info) continue;
      const caps = info.capabilities.join(", ") || "no capabilities";
      add(
        side,
        change.symbol,
        info.location,
        [info.no_alloc && "@no_alloc", info.gpu && "GPU", caps]
          .filter(Boolean)
          .join(" · "),
      );
    }
  }
  const unique = new Map(rows.map((row) => [JSON.stringify(row), row]));
  return [
    ...unique.values(),
    {
      label: "Open full JSON report",
      detail: "Includes coverage gaps, observations and source digests",
    },
  ];
}

function offset(text, row) {
  const bytes = Buffer.from(text);
  if (createHash("sha256").update(bytes).digest("hex") !== row.sha256) {
    throw Error(
      "Source changed or the wrong file was selected. Compare again.",
    );
  }
  const i = row.loc.start_byte;
  if (
    !Number.isSafeInteger(i) ||
    i < 0 ||
    i >= bytes.length ||
    (bytes[i] & 192) === 128
  ) {
    throw Error("Invalid source location from Slime.");
  }
  // VS Code positionAt uses UTF-16 code units. Slime spans use UTF-8 bytes.
  return bytes.subarray(0, i).toString("utf8").length;
}

async function jump(vscode, row, root) {
  if (!vscode.workspace.isTrusted) return;
  let uri = root;
  if (row.loc.file !== "input.slime") {
    const parts = row.loc.file.replaceAll("\\", "/").split("/");
    if (
      parts.length < 2 ||
      parts.some((s) => !s || s === ".." || s === "." || s.includes(":")) ||
      !parts.at(-1).endsWith(".slime")
    )
      throw Error("Unknown Slime source label.");
    const relative = parts.slice(1).join("/");
    // External dependencies may be anywhere. Only consider known workspace
    // files, or a file explicitly picked by the developer.
    const folder = vscode.workspace.getWorkspaceFolder(root);
    const pattern = /^[a-zA-Z0-9_./-]+$/.test(relative)
      ? "**/" + relative
      : "**/*.slime";
    const found = folder
      ? await vscode.workspace.findFiles(
          new vscode.RelativePattern(folder, pattern),
          "**/{target,.git,node_modules}/**",
        )
      : [];
    const matches = [];
    for (const file of found) {
      if (file.scheme !== "file" || !file.path.endsWith("/" + relative))
        continue;
      const bytes = await vscode.workspace.fs.readFile(file);
      if (createHash("sha256").update(bytes).digest("hex") === row.sha256)
        matches.push(file);
    }
    if (matches.length === 1) uri = matches[0];
    else if (matches.length > 1) {
      const pick = await vscode.window.showQuickPick(
        matches.map((file) => ({
          label: path.relative(folder.uri.fsPath, file.fsPath),
          uri: file,
        })),
        { title: "Choose the matching source copy" },
      );
      uri = pick?.uri;
    } else {
      [uri] =
        (await vscode.window.showOpenDialog({
          title: "Locate " + row.loc.file,
          filters: { Slime: ["slime"] },
          canSelectMany: false,
        })) || [];
    }
  }
  if (!uri || uri.scheme !== "file" || !vscode.workspace.isTrusted) return;
  const doc = await vscode.workspace.openTextDocument(uri);
  if (doc.isDirty) throw Error("Save the source and compare again.");
  const position = doc.positionAt(offset(doc.getText(), row));
  return vscode.window.showTextDocument(doc, {
    selection: new vscode.Range(position, position),
    preview: true,
  });
}

async function review(vscode) {
  const select = async (title, filters) => {
    const [uri] =
      (await vscode.window.showOpenDialog({
        title,
        filters,
        canSelectMany: false,
      })) || [];
    if (uri && uri.scheme !== "file") throw Error("Choose a local file.");
    return uri;
  };
  const roots = {};
  for (const [side, title] of [
    ["before", "Choose baseline"],
    ["after", "Choose candidate"],
  ]) {
    const uri = await select(title + " · .slime file or slime.toml", {
      Slime: ["slime", "toml"],
    });
    if (!uri) return;
    if (path.basename(uri.fsPath) === "slime.toml")
      roots[side] = vscode.Uri.file(path.dirname(uri.fsPath));
    else if (uri.fsPath.endsWith(".slime")) roots[side] = uri;
    else throw Error("Select slime.toml or a Slime source file.");
  }
  const fixture = await select("Choose an ordered observation case", {
    Slime: ["case"],
  });
  if (!fixture || !vscode.workspace.isTrusted) return;
  const command = vscode.workspace
    .getConfiguration("slime")
    .get("cli.path", "slime");
  const report = await compare(
    command,
    roots.before.fsPath,
    roots.after.fsPath,
    fixture.fsPath,
  );
  const impact = report.impact;
  const verdict =
    {
      needs_review: "Observed difference",
      equivalent_observations: "Observations matched",
    }[report.verdict] ?? report.verdict;
  const selected = await vscode.window.showQuickPick(choices(report), {
    title:
      verdict +
      " · " +
      impact.changed.length +
      " changed functions · " +
      impact.layout_changes.length +
      " changed layouts",
    placeHolder: "Search calls and declarations · Tests were not run",
    matchOnDescription: true,
    matchOnDetail: true,
  });
  if (!selected) return;
  if (selected.loc) return jump(vscode, selected, roots[selected.side]);
  const doc = await vscode.workspace.openTextDocument({
    language: "json",
    content: JSON.stringify(report, null, 2),
  });
  return vscode.window.showTextDocument(doc, vscode.ViewColumn.Beside);
}
module.exports = { choices, offset, jump, review };
