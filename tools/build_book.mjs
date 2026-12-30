#!/usr/bin/env node
// Zero-dependency static HTML renderer for docs/book/*.md.
// Produces responsive, dark/light-aware, phone-friendly offline pages.

import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(__dirname, "..");
const SRC_DIR = join(ROOT, "docs/book");
const OUT_DIR = resolve(process.argv[2] ?? join(ROOT, "site/book"));

const NAV = [
  ["index.html", "Overview"],
  ["01-first-project.html", "1. First project"],
  ["02-ownership-and-borrowing.html", "2. Ownership"],
  ["03-types-errors-and-tests.html", "3. Types & tests"],
  ["04-collections-and-no-alloc.html", "4. Collections"],
  ["05-capabilities-and-rewind.html", "5. Rewind & proof"],
  ["06-gpu-and-shipping.html", "6. GPU & shipping"],
  ["from-rust.html", "From Rust"],
  ["from-blood.html", "From Blood"],
  ["reference.html", "Reference"],
];

function esc(s) {
  return s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function inline(text) {
  const parts = [];
  let rest = text;
  const re = /(`[^`]+`|\*\*[^*]+\*\*|\[[^\]]+\]\([^)]+\))/;
  while (rest.length > 0) {
    const m = re.exec(rest);
    if (!m) {
      parts.push(esc(rest));
      break;
    }
    if (m.index > 0) parts.push(esc(rest.slice(0, m.index)));
    const tok = m[0];
    if (tok.startsWith("`")) {
      parts.push(`<code>${esc(tok.slice(1, -1))}</code>`);
    } else if (tok.startsWith("**")) {
      parts.push(`<strong>${esc(tok.slice(2, -2))}</strong>`);
    } else {
      const lm = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(tok);
      const href = lm[2].replace(/\.md(#.*)?$/, ".html$1");
      parts.push(`<a href="${esc(href)}">${esc(lm[1])}</a>`);
    }
    rest = rest.slice(m.index + tok.length);
  }
  return parts.join("");
}

function renderMarkdown(md) {
  const lines = md.replace(/\r\n/g, "\n").split("\n");
  const out = [];
  let i = 0;
  let title = "Slime Book";

  while (i < lines.length) {
    const line = lines[i];
    if (line.trim() === "") {
      i++;
      continue;
    }
    const fence = /^```([^\n]*)$/.exec(line);
    if (fence) {
      const info = fence[1].trim();
      const buf = [];
      i++;
      while (i < lines.length && !lines[i].startsWith("```")) {
        buf.push(lines[i]);
        i++;
      }
      i++;
      const badge = info ? `<div class="code-label">${esc(info)}</div>` : "";
      out.push(`<div class="code-wrap">${badge}<pre><code>${esc(buf.join("\n"))}</code></pre></div>`);
      continue;
    }
    const h = /^(#{1,4})\s+(.+)$/.exec(line);
    if (h) {
      const level = h[1].length;
      if (level === 1) title = h[2].trim();
      const id = h[2].toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
      out.push(`<h${level} id="${id}">${inline(h[2].trim())}</h${level}>`);
      i++;
      continue;
    }
    if (/^\|.+\|$/.test(line) && i + 1 < lines.length && /^\|[\s:|-]+\|$/.test(lines[i + 1])) {
      const header = line.split("|").slice(1, -1).map((c) => `<th>${inline(c.trim())}</th>`).join("");
      i += 2;
      const rows = [];
      while (i < lines.length && /^\|.+\|$/.test(lines[i])) {
        const cols = lines[i].split("|").slice(1, -1).map((c) => `<td>${inline(c.trim())}</td>`).join("");
        rows.push(`<tr>${cols}</tr>`);
        i++;
      }
      out.push(`<div class="table-wrap"><table><thead><tr>${header}</tr></thead><tbody>${rows.join("")}</tbody></table></div>`);
      continue;
    }
    if (/^[-*]\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^[-*]\s+/.test(lines[i])) {
        items.push(`<li>${inline(lines[i].replace(/^[-*]\s+/, ""))}</li>`);
        i++;
      }
      out.push(`<ul>${items.join("")}</ul>`);
      continue;
    }
    if (/^\d+\.\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\d+\.\s+/.test(lines[i])) {
        items.push(`<li>${inline(lines[i].replace(/^\d+\.\s+/, ""))}</li>`);
        i++;
      }
      out.push(`<ol>${items.join("")}</ol>`);
      continue;
    }
    if (line.startsWith("> ")) {
      const quote = [];
      while (i < lines.length && lines[i].startsWith("> ")) {
        quote.push(inline(lines[i].slice(2)));
        i++;
      }
      out.push(`<blockquote>${quote.join(" ")}</blockquote>`);
      continue;
    }
    const para = [];
    while (i < lines.length && lines[i].trim() !== "" && !lines[i].startsWith("```") && !lines[i].startsWith("#") && !/^[-*]\s+/.test(lines[i]) && !/^\d+\.\s+/.test(lines[i]) && !/^\|.+\|$/.test(lines[i]) && !lines[i].startsWith("> ")) {
      para.push(inline(lines[i].trim()));
      i++;
    }
    out.push(`<p>${para.join(" ")}</p>`);
  }
  return { title, html: out.join("\n") };
}

const CSS = `:root{color-scheme:dark light;--bg:#0f1214;--surface:#161b1f;--line:#283138;--ink:#edf2f0;--muted:#99a5ad;--accent:#b8f35d;--blue:#5ec2db;--font:-apple-system,BlinkMacSystemFont,"Inter",system-ui,sans-serif;--mono:ui-monospace,"SF Mono",Menlo,monospace}
@media(prefers-color-scheme:light){:root{--bg:#f6f7f6;--surface:#ffffff;--line:#d5dcdd;--ink:#161b1d;--muted:#526067;--accent:#4d7808;--blue:#186485}}
*{box-sizing:border-box}html,body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.6 var(--font);overflow-x:hidden}
a{color:var(--blue);text-decoration:none}a:hover{text-decoration:underline}
.layout{display:grid;grid-template-columns:230px minmax(0,1fr);min-height:100vh}
nav{background:var(--surface);border-right:1px solid var(--line);padding:16px 14px;display:flex;flex-direction:column;gap:4px}
nav .brand{font-weight:700;color:var(--ink);margin-bottom:8px;font-size:15px}
nav a{padding:6px 8px;border-radius:6px;color:var(--muted);font-size:13.5px}
nav a.active,nav a:hover{background:var(--bg);color:var(--ink);text-decoration:none}
main{max-width:780px;width:100%;padding:28px 24px 64px;margin:0 auto}
h1{font-size:clamp(24px,4vw,34px);line-height:1.15;margin:0 0 14px}
h2{font-size:21px;margin:28px 0 10px;border-bottom:1px solid var(--line);padding-bottom:4px}
h3{font-size:16.5px;margin:20px 0 8px}
code{font-family:var(--mono);font-size:.9em;background:var(--surface);padding:1px 5px;border-radius:4px;border:1px solid var(--line)}
.code-wrap{margin:12px 0;background:var(--surface);border:1px solid var(--line);border-radius:8px;overflow:hidden}
.code-label{font:600 11px/1 var(--mono);color:var(--muted);padding:6px 12px;border-bottom:1px solid var(--line)}
pre{margin:0;padding:12px;overflow-x:auto;font:12.5px/1.55 var(--mono)}
pre code{background:none;border:0;padding:0}
blockquote{margin:12px 0;padding:10px 14px;border-left:3px solid var(--accent);background:var(--surface);color:var(--muted);border-radius:0 6px 6px 0}
.table-wrap{overflow-x:auto;margin:12px 0}
table{width:100%;border-collapse:collapse;font-size:13.5px}
th,td{text-align:left;padding:8px 10px;border-bottom:1px solid var(--line)}
th{color:var(--muted);font-weight:600}
.pager{display:flex;justify-content:space-between;gap:12px;margin-top:36px;padding-top:16px;border-top:1px solid var(--line);flex-wrap:wrap}
@media(max-width:760px){.layout{grid-template-columns:minmax(0,1fr)}nav{flex-direction:row;overflow-x:auto;border-right:0;border-bottom:1px solid var(--line);padding:10px;white-space:nowrap}nav .brand{margin:0 8px 0 0;display:flex;align-items:center}main{padding:18px 14px 48px}}`;

mkdirSync(OUT_DIR, { recursive: true });
const mdFiles = readdirSync(SRC_DIR).filter((f) => f.endsWith(".md")).sort();
for (const file of mdFiles) {
  const outName = basename(file, ".md") + ".html";
  const { title, html } = renderMarkdown(readFileSync(join(SRC_DIR, file), "utf8"));
  const navLinks = NAV.map(([href, label]) =>
    `<a href="${href}"${href === outName ? ' class="active"' : ""}>${esc(label)}</a>`
  ).join("");
  const idx = NAV.findIndex(([href]) => href === outName);
  const prev = idx > 0 ? `<a href="${NAV[idx - 1][0]}">&larr; ${esc(NAV[idx - 1][1])}</a>` : "<span></span>";
  const next = idx >= 0 && idx + 1 < NAV.length ? `<a href="${NAV[idx + 1][0]}">${esc(NAV[idx + 1][1])} &rarr;</a>` : "<span></span>";
  const page = `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Ccircle cx='16' cy='16' r='12' stroke='black' fill='none' stroke-width='5' stroke-dasharray='0 6.28' stroke-linecap='round'/%3E%3C/svg%3E">
  <title>${esc(title)} — Slime Book</title>
  <style>${CSS}</style>
</head>
<body>
  <div class="layout">
    <nav aria-label="Book navigation">
      <a class="brand" href="../index.html">Slime</a>
      <a href="../playground.html">Playground</a>
      ${navLinks}
    </nav>
    <main>
      ${html}
      <div class="pager">${prev}${next}</div>
    </main>
  </div>
</body>
</html>
`;
  writeFileSync(join(OUT_DIR, outName), page, "utf8");
}
console.log(`Built ${mdFiles.length} book pages in ${OUT_DIR}`);
