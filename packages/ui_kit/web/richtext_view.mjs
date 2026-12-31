// Pure-DOM rich text span renderer consuming Slime createRichText spans + preedit.
import {STYLE} from './core.mjs';

const encoder = new TextEncoder();
const decoder = new TextDecoder('utf-8');

export function renderRichPreview(container, rt, preedit = '') {
  const bytes = encoder.encode(rt.committedText);
  const spans = rt.spans;
  const pts = new Set([0, bytes.length]);
  for (const s of spans) {
    if (s.start >= 0 && s.end <= bytes.length && s.start < s.end) {
      pts.add(s.start);
      pts.add(s.end);
    }
  }
  const sorted = Array.from(pts).sort((a, b) => a - b);
  const frag = document.createDocumentFragment();
  for (let i = 0; i + 1 < sorted.length; i++) {
    const lo = sorted[i], hi = sorted[i + 1];
    const slice = decoder.decode(bytes.subarray(lo, hi));
    let flags = 0;
    for (const s of spans) if (s.start <= lo && s.end >= hi) flags |= s.flags;
    let node = document.createTextNode(slice);
    if (flags & STYLE.CODE) {
      const code = document.createElement('code');
      code.className = 'uk-rt-code';
      code.append(node);
      node = code;
    }
    if (flags & STYLE.BOLD) {
      const b = document.createElement('strong');
      b.append(node);
      node = b;
    }
    if (flags & STYLE.ITALIC) {
      const em = document.createElement('em');
      em.append(node);
      node = em;
    }
    if (flags & STYLE.UNDERLINE) {
      const u = document.createElement('u');
      u.append(node);
      node = u;
    }
    if (flags & STYLE.STRIKE) {
      const s = document.createElement('s');
      s.append(node);
      node = s;
    }
    if (flags & STYLE.HEADING1) {
      const sp = document.createElement('span');
      sp.className = 'uk-rt-h1';
      sp.append(node);
      node = sp;
    } else if (flags & STYLE.HEADING2) {
      const sp = document.createElement('span');
      sp.className = 'uk-rt-h2';
      sp.append(node);
      node = sp;
    }
    if (flags & STYLE.QUOTE) {
      const sp = document.createElement('span');
      sp.className = 'uk-rt-quote';
      sp.append(node);
      node = sp;
    }
    if (flags & STYLE.LINK) {
      const a = document.createElement('span');
      a.style.textDecoration = 'underline';
      a.style.color = 'var(--focus)';
      a.append(node);
      node = a;
    }
    frag.append(node);
  }
  if (preedit) {
    const pe = document.createElement('span');
    pe.className = 'uk-rt-preedit';
    pe.textContent = preedit;
    frag.append(pe);
  }
  container.dir = rt.direction;
  container.replaceChildren(frag);
}
