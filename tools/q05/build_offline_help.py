#!/usr/bin/env python3
"""Build or verify the self-contained, mobile-ready, searchable offline Slime manual.

Generated strictly from `docs/book/*.md`, `docs/spec/generated/*.md`,
`docs/spec/generated/facts.json`, and `skills/slime/SKILL.md` — zero hand-typed
versions/counts and zero external network dependencies.

Usage:
  python3 -B tools/q05/build_offline_help.py --write
  python3 -B tools/q05/build_offline_help.py --check
"""

from __future__ import annotations

import argparse
import html
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OUT_PATH = ROOT / "docs" / "book" / "offline-help.html"
FACTS_PATH = ROOT / "docs" / "spec" / "generated" / "facts.json"

BOOK_FILES = [
    "docs/book/index.md",
    "docs/book/01-first-project.md",
    "docs/book/02-ownership-and-borrowing.md",
    "docs/book/03-types-errors-and-tests.md",
    "docs/book/04-collections-and-no-alloc.md",
    "docs/book/05-capabilities-and-rewind.md",
    "docs/book/06-gpu-and-shipping.md",
    "docs/book/07-working-apps-tour.md",
    "docs/book/08-editions-and-diagrams.md",
    "docs/book/09-deploy-debug-and-limits.md",
    "docs/book/10-pilot-user-kit.md",
    "docs/book/from-rust.md",
    "docs/book/from-blood.md",
    "docs/book/reference.md",
    "skills/slime/SKILL.md",
    "docs/spec/generated/cli-and-mcp.md",
    "docs/spec/generated/stdlib-and-packages.md",
    "docs/spec/generated/diagnostics.md",
    "docs/spec/generated/targets.md",
    "docs/spec/generated/trap-codes-and-abi.md",
]


def extract_title(md: str, fallback: str) -> str:
    for line in md.splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    return fallback


def slug_for(rel: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", rel.lower()).strip("-")


def render_page_html(facts: dict, docs: list[dict[str, str]]) -> str:
    ver = str(facts["cargo"]["compiler_version"])
    err_count = str(len(facts["diagnostics"]))
    std_count = str(len(facts["stdlib_modules"]))
    pkg_count = str(len(facts["packages"]))
    target_count = str(len(facts["targets"]))
    nav_items = "\n".join(
        f'      <a href="#{d["id"]}" data-nav="{d["id"]}">{html.escape(d["title"])}</a>'
        for d in docs
    )
    sections_json = json.dumps(docs, ensure_ascii=True).replace("</", "<\\/")
    header_meta = f"v{html.escape(ver)} · {html.escape(err_count)} diagnostics · {html.escape(std_count)} std modules · {html.escape(pkg_count)} packages · {html.escape(target_count)} targets · 100% offline"
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Slime Offline Manual</title>
<style>
:root {{
  --bg: #ffffff;
  --fg: #14171a;
  --muted: #52606d;
  --panel: #f5f7fa;
  --border: #d9e2ec;
  --accent: #0071e8;
}}
@media (prefers-color-scheme: dark) {{
  :root {{
    --bg: #111418;
    --fg: #edf2f7;
    --muted: #9aa5b1;
    --panel: #1a2027;
    --border: #2d3748;
    --accent: #3da5ff;
  }}
}}
* {{ box-sizing: border-box; }}
html, body {{ margin: 0; padding: 0; background: var(--bg); color: var(--fg); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; line-height: 1.5; max-width: 100vw; overflow-x: hidden; }}
header {{ position: sticky; top: 0; z-index: 10; background: var(--panel); border-bottom: 1px solid var(--border); padding: 10px 14px; display: flex; flex-wrap: wrap; gap: 10px; align-items: center; justify-content: space-between; }}
.brand {{ font-weight: 700; font-size: 16px; }}
.meta {{ font-size: 12px; color: var(--muted); }}
#search {{ width: min(360px, 100%); padding: 8px 10px; font-size: 15px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--fg); }}
.layout {{ display: grid; grid-template-columns: 260px minmax(0, 1fr); gap: 0; min-height: calc(100vh - 60px); }}
nav {{ border-right: 1px solid var(--border); padding: 12px; background: var(--panel); overflow-y: auto; }}
nav a {{ display: block; padding: 6px 8px; margin-bottom: 2px; border-radius: 4px; color: var(--fg); text-decoration: none; font-size: 13px; overflow-wrap: anywhere; }}
nav a:hover, nav a.active {{ background: var(--accent); color: #ffffff; }}
main {{ padding: 16px 20px; min-width: 0; max-width: 960px; }}
article {{ border-bottom: 1px solid var(--border); padding: 12px 0 20px; }}
article.hidden {{ display: none; }}
h2 {{ margin: 0 0 6px; font-size: 19px; overflow-wrap: anywhere; }}
.path {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; color: var(--muted); margin-bottom: 8px; word-break: break-all; }}
pre {{ margin: 0; padding: 12px; border-radius: 6px; background: var(--panel); border: 1px solid var(--border); overflow-x: auto; white-space: pre-wrap; word-break: break-word; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12.5px; line-height: 1.45; }}
#status {{ font-size: 13px; color: var(--muted); margin-bottom: 12px; }}
@media (max-width: 720px) {{
  .layout {{ grid-template-columns: 1fr; }}
  nav {{ border-right: none; border-bottom: 1px solid var(--border); max-height: 180px; }}
  main {{ padding: 12px; }}
  header {{ padding: 10px 12px; }}
}}
</style>
</head>
<body>
<header>
  <div>
    <div class="brand">Slime Offline Manual</div>
    <div class="meta">{header_meta}</div>
  </div>
  <input id="search" type="search" placeholder="Search chapters, CLI, stdlib, E0406..." aria-label="Search documentation">
</header>
<div class="layout">
  <nav id="nav">
{nav_items}
  </nav>
  <main>
    <div id="status"></div>
    <div id="content"></div>
  </main>
</div>
<script>
const DOCS = {sections_json};
const contentEl = document.getElementById("content");
const statusEl = document.getElementById("status");
const searchEl = document.getElementById("search");
const navLinks = Array.from(document.querySelectorAll("nav a"));

for (const doc of DOCS) {{
  const art = document.createElement("article");
  art.id = doc.id;
  art.dataset.hay = (doc.title + "\\n" + doc.path + "\\n" + doc.body).toLowerCase();
  const h = document.createElement("h2");
  h.textContent = doc.title;
  const p = document.createElement("div");
  p.className = "path";
  p.textContent = doc.path;
  const pre = document.createElement("pre");
  pre.textContent = doc.body;
  art.appendChild(h);
  art.appendChild(p);
  art.appendChild(pre);
  contentEl.appendChild(art);
}}

const articles = Array.from(document.querySelectorAll("main article"));

function filterDocs() {{
  const q = searchEl.value.trim().toLowerCase();
  const terms = q ? q.split(/\\s+/) : [];
  let shown = 0;
  for (let i = 0; i < articles.length; i++) {{
    const art = articles[i];
    const ok = terms.every((t) => art.dataset.hay.includes(t));
    art.classList.toggle("hidden", !ok);
    navLinks[i].style.display = ok ? "block" : "none";
    if (ok) shown++;
  }}
  statusEl.textContent = q
    ? `Showing ${{shown}} of ${{articles.length}} sections matching "${{searchEl.value.trim()}}".`
    : `Showing all ${{articles.length}} offline sections (zero external requests).`;
}}

searchEl.addEventListener("input", filterDocs);
filterDocs();
</script>
</body>
</html>
"""


def build_html() -> str:
    facts = json.loads(FACTS_PATH.read_text(encoding="utf-8"))
    docs = []
    for rel in BOOK_FILES:
        p = ROOT / rel
        if not p.is_file():
            raise FileNotFoundError(f"missing documentation source: {rel}")
        text = p.read_text(encoding="utf-8")
        docs.append({
            "id": slug_for(rel),
            "path": rel,
            "title": extract_title(text, rel),
            "body": text,
        })
    return render_page_html(facts, docs)


def main() -> int:
    ap = argparse.ArgumentParser()
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true")
    mode.add_argument("--check", action="store_true")
    args = ap.parse_args()

    rendered = build_html()
    if args.write:
        OUT_PATH.write_text(rendered, encoding="utf-8")
        print(f"wrote {OUT_PATH.relative_to(ROOT)} ({len(rendered.encode('utf-8'))} bytes, {len(BOOK_FILES)} sections)")
        return 0

    if not OUT_PATH.is_file():
        print(f"FAIL: missing {OUT_PATH.relative_to(ROOT)}; run --write", file=sys.stderr)
        return 1
    current = OUT_PATH.read_text(encoding="utf-8")
    if current != rendered:
        print(f"FAIL: {OUT_PATH.relative_to(ROOT)} is stale; run `python3 -B tools/q05/build_offline_help.py --write`", file=sys.stderr)
        return 1
    if re.search(r'(?:src|href)\s*=\s*["\']https?://', current, re.I):
        print("FAIL: offline-help.html contains external http(s) asset links", file=sys.stderr)
        return 1
    print(f"OK: {OUT_PATH.relative_to(ROOT)} fresh ({len(rendered.encode('utf-8'))} bytes, {len(BOOK_FILES)} offline sections)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
