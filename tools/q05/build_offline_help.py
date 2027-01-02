#!/usr/bin/env python3
"""Build or verify the self-contained, mobile-ready, searchable offline Slime manual.

Generated strictly from `docs/book/*.md`, `docs/spec/generated/*.md`,
`docs/spec/generated/facts.json`, and `skills/slime/SKILL.md` — zero hand-typed
versions/counts, zero external network dependencies, and semantic HTML rendered
without `innerHTML`.

Usage:
  python3 -B tools/q05/build_offline_help.py --write
  python3 -B tools/q05/build_offline_help.py --check
"""

from __future__ import annotations

import argparse
import html
import json
import posixpath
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
    "docs/spec/generated/rule-index.md",
]

INLINE_TOKEN_RE = re.compile(
    r"(`[^`]+`|\[[^\]]+\]\([^)]+\)|\*\*[^*]+\*\*|\*[^*\s][^*]*\*)"
)
TABLE_SEP_RE = re.compile(r"^\s*\|?(?:\s*:?-{2,}:?\s*\|)+\s*:?-{2,}:?\s*\|?\s*$")
HEADING_RE = re.compile(r"^(#{1,6})\s+(.*)$")
UL_RE = re.compile(r"^\s*[-*+]\s+(.*)$")
OL_RE = re.compile(r"^\s*\d+\.\s+(.*)$")
HR_RE = re.compile(r"^\s*(?:---+|___+|\*\*\*+)\s*$")


def extract_title(md: str, fallback: str) -> str:
    for line in md.splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    return fallback


def slug_for(rel: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", rel.lower()).strip("-")


def _resolve_doc_href(raw_href: str, current_rel: str, slug_by_path: dict[str, str]) -> str | None:
    href = raw_href.strip()
    if not href or href.startswith(("http://", "https://", "mailto:", "javascript:", "data:")):
        return None
    if href.startswith("#"):
        return href
    path_part = href.split("#", 1)[0]
    base_dir = posixpath.dirname(current_rel)
    resolved = posixpath.normpath(posixpath.join(base_dir, path_part))
    if resolved in slug_by_path:
        return f"#{slug_by_path[resolved]}"
    return None


def _render_inline(text: str, current_rel: str, slug_by_path: dict[str, str]) -> str:
    out: list[str] = []
    pos = 0
    for match in INLINE_TOKEN_RE.finditer(text):
        if match.start() > pos:
            out.append(html.escape(text[pos : match.start()], quote=True))
        tok = match.group(0)
        if tok.startswith("`"):
            out.append(f"<code>{html.escape(tok[1:-1], quote=True)}</code>")
        elif tok.startswith("["):
            split = tok.find("](")
            label = tok[1:split]
            raw_href = tok[split + 2 : -1]
            target = _resolve_doc_href(raw_href, current_rel, slug_by_path)
            escaped_label = _render_inline(label, current_rel, slug_by_path)
            if target is not None:
                out.append(f'<a href="{html.escape(target, quote=True)}">{escaped_label}</a>')
            else:
                out.append(f'<span class="ext-ref">{escaped_label}</span>')
        elif tok.startswith("**"):
            out.append(f"<strong>{_render_inline(tok[2:-2], current_rel, slug_by_path)}</strong>")
        else:
            out.append(f"<em>{_render_inline(tok[1:-1], current_rel, slug_by_path)}</em>")
        pos = match.end()
    if pos < len(text):
        out.append(html.escape(text[pos:], quote=True))
    return "".join(out)


def _split_table_row(line: str) -> list[str]:
    stripped = line.strip()
    if stripped.startswith("|"):
        stripped = stripped[1:]
    if stripped.endswith("|"):
        stripped = stripped[:-1]
    return [cell.strip() for cell in re.split(r"(?<!\\)\|", stripped)]


def render_markdown_html(md: str, current_rel: str, slug_by_path: dict[str, str]) -> str:
    lines = md.splitlines()
    parts: list[str] = []
    i = 0
    n = len(lines)

    while i < n:
        line = lines[i]
        stripped = line.strip()

        if not stripped:
            i += 1
            continue

        if stripped.startswith("```") or stripped.startswith("~~~"):
            fence = stripped[:3]
            lang = stripped[3:].strip().split()[0] if stripped[3:].strip() else ""
            i += 1
            code_lines: list[str] = []
            while i < n and not lines[i].strip().startswith(fence):
                code_lines.append(lines[i])
                i += 1
            if i < n:
                i += 1
            lang_attr = f' class="language-{html.escape(lang, quote=True)}"' if lang else ""
            code_html = html.escape("\n".join(code_lines), quote=True)
            parts.append(f"<pre><code{lang_attr}>{code_html}</code></pre>")
            continue

        m_head = HEADING_RE.match(line)
        if m_head:
            level = min(6, len(m_head.group(1)) + 2)
            parts.append(f"<h{level}>{_render_inline(m_head.group(2).strip(), current_rel, slug_by_path)}</h{level}>")
            i += 1
            continue

        if HR_RE.match(line):
            parts.append("<hr>")
            i += 1
            continue

        if "|" in line and i + 1 < n and TABLE_SEP_RE.match(lines[i + 1]):
            headers = _split_table_row(line)
            i += 2
            rows: list[list[str]] = []
            while i < n and lines[i].strip() and "|" in lines[i]:
                rows.append(_split_table_row(lines[i]))
                i += 1
            thead = "".join(f"<th>{_render_inline(c, current_rel, slug_by_path)}</th>" for c in headers)
            tbody_rows = []
            for row in rows:
                padded = row + [""] * max(0, len(headers) - len(row))
                cells = "".join(f"<td>{_render_inline(c, current_rel, slug_by_path)}</td>" for c in padded[: len(headers)])
                tbody_rows.append(f"<tr>{cells}</tr>")
            parts.append(f'<div class="table-wrap"><table><thead><tr>{thead}</tr></thead><tbody>{"".join(tbody_rows)}</tbody></table></div>')
            continue

        if stripped.startswith(">"):
            quote_lines: list[str] = []
            while i < n and lines[i].lstrip().startswith(">"):
                quote_lines.append(re.sub(r"^\s*>\s?", "", lines[i]))
                i += 1
            inner = render_markdown_html("\n".join(quote_lines), current_rel, slug_by_path)
            parts.append(f"<blockquote>{inner}</blockquote>")
            continue

        m_ul = UL_RE.match(line)
        if m_ul:
            items: list[str] = []
            while i < n:
                m_item = UL_RE.match(lines[i])
                if not m_item:
                    break
                items.append(f"<li>{_render_inline(m_item.group(1), current_rel, slug_by_path)}</li>")
                i += 1
            parts.append(f'<ul>{"".join(items)}</ul>')
            continue

        m_ol = OL_RE.match(line)
        if m_ol:
            items = []
            while i < n:
                m_item = OL_RE.match(lines[i])
                if not m_item:
                    break
                items.append(f"<li>{_render_inline(m_item.group(1), current_rel, slug_by_path)}</li>")
                i += 1
            parts.append(f'<ol>{"".join(items)}</ol>')
            continue

        para: list[str] = []
        while i < n:
            cur = lines[i]
            cur_s = cur.strip()
            if (
                not cur_s
                or cur_s.startswith(("```", "~~~", ">"))
                or HEADING_RE.match(cur)
                or HR_RE.match(cur)
                or UL_RE.match(cur)
                or OL_RE.match(cur)
                or ("|" in cur and i + 1 < n and TABLE_SEP_RE.match(lines[i + 1]))
            ):
                break
            para.append(cur_s)
            i += 1
        parts.append(f"<p>{_render_inline(' '.join(para), current_rel, slug_by_path)}</p>")

    return "\n".join(parts)


def render_page_html(facts: dict, docs: list[dict[str, str]]) -> str:
    ver = str(facts["cargo"]["compiler_version"])
    err_count = str(len(facts["diagnostics"]))
    std_count = str(len(facts["stdlib_modules"]))
    pkg_count = str(len(facts["packages"]))
    target_count = str(len(facts["targets"]))
    slug_by_path = {d["path"]: d["id"] for d in docs}
    nav_items = "\n".join(
        f'      <a href="#{html.escape(d["id"], quote=True)}" data-nav="{html.escape(d["id"], quote=True)}">{html.escape(d["title"])}</a>'
        for d in docs
    )
    rendered_articles = "\n".join(
        (
            f'      <article id="{html.escape(d["id"], quote=True)}">\n'
            f'        <h2>{html.escape(d["title"])}</h2>\n'
            f'        <div class="path">{html.escape(d["path"])}</div>\n'
            f'        <div class="md">\n{render_markdown_html(d["body"], d["path"], slug_by_path)}\n        </div>\n'
            f"      </article>"
        )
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
html, body {{ margin: 0; padding: 0; background: var(--bg); color: var(--fg); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif; line-height: 1.55; max-width: 100vw; overflow-x: hidden; }}
header {{ position: sticky; top: 0; z-index: 10; background: var(--panel); border-bottom: 1px solid var(--border); padding: 10px 14px; display: flex; flex-wrap: wrap; gap: 10px; align-items: center; justify-content: space-between; }}
.brand {{ font-weight: 700; font-size: 16px; }}
.meta {{ font-size: 12px; color: var(--muted); }}
#search {{ width: min(360px, 100%); padding: 8px 10px; font-size: 15px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--fg); }}
.layout {{ display: grid; grid-template-columns: 260px minmax(0, 1fr); gap: 0; min-height: calc(100vh - 60px); }}
nav {{ border-right: 1px solid var(--border); padding: 12px; background: var(--panel); overflow-y: auto; }}
nav a {{ display: block; padding: 6px 8px; margin-bottom: 2px; border-radius: 4px; color: var(--fg); text-decoration: none; font-size: 13px; overflow-wrap: anywhere; }}
nav a:hover, nav a.active {{ background: var(--accent); color: #ffffff; }}
main {{ padding: 16px 20px; min-width: 0; max-width: 960px; }}
article {{ border-bottom: 1px solid var(--border); padding: 16px 0 24px; overflow-wrap: anywhere; }}
article.hidden {{ display: none; }}
h2 {{ margin: 0 0 6px; font-size: 21px; overflow-wrap: anywhere; }}
.md h3 {{ margin: 18px 0 8px; font-size: 17px; }}
.md h4 {{ margin: 16px 0 6px; font-size: 15px; }}
.md h5, .md h6 {{ margin: 12px 0 4px; font-size: 14px; }}
.md p {{ margin: 8px 0; }}
.md ul, .md ol {{ margin: 8px 0; padding-left: 22px; }}
.md li {{ margin: 3px 0; }}
.md a {{ color: var(--accent); text-decoration: underline; }}
.md .ext-ref {{ color: var(--muted); }}
.md code {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12.5px; background: var(--panel); padding: 1px 4px; border-radius: 4px; }}
.md blockquote {{ margin: 10px 0; padding: 6px 12px; border-left: 3px solid var(--accent); background: var(--panel); border-radius: 0 6px 6px 0; }}
.md hr {{ border: 0; border-top: 1px solid var(--border); margin: 16px 0; }}
.table-wrap {{ overflow-x: auto; max-width: 100%; margin: 10px 0; }}
table {{ border-collapse: collapse; width: 100%; font-size: 13px; }}
th, td {{ border: 1px solid var(--border); padding: 6px 8px; text-align: left; vertical-align: top; }}
th {{ background: var(--panel); font-weight: 600; }}
.path {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; color: var(--muted); margin-bottom: 10px; word-break: break-all; }}
pre {{ margin: 10px 0; padding: 12px; border-radius: 6px; background: var(--panel); border: 1px solid var(--border); overflow-x: auto; white-space: pre-wrap; word-break: break-word; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12.5px; line-height: 1.45; }}
pre code {{ background: none; padding: 0; }}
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
    <div id="content">
{rendered_articles}
    </div>
  </main>
</div>
<script>
const DOCS = {sections_json};
const statusEl = document.getElementById("status");
const searchEl = document.getElementById("search");
const navLinks = Array.from(document.querySelectorAll("nav a"));
const articles = Array.from(document.querySelectorAll("main article"));

for (let i = 0; i < DOCS.length && i < articles.length; i++) {{
  const doc = DOCS[i];
  articles[i].dataset.hay = (doc.title + "\\n" + doc.path + "\\n" + doc.body).toLowerCase();
}}

function filterDocs() {{
  const q = searchEl.value.trim().toLowerCase();
  const terms = q ? q.split(/\\s+/) : [];
  let shown = 0;
  for (let i = 0; i < articles.length; i++) {{
    const art = articles[i];
    const ok = terms.every((t) => (art.dataset.hay || "").includes(t));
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
