// Blind adversarial review test for Y03 (packages/ui_kit) by reviewer-spruce (helium-spruce).
// Usage: node packages/ui_kit/tests/review_spruce_adversarial.mjs <path-to-ui_kit.wasm>
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  UiKitCore,
  WIDGET_ROLE,
  WIDGET_FLAG,
  STYLE,
  FORM_ERR,
  REPLAY_EVENT,
} from '../web/core.mjs';
import { Ledger } from '../web/ledger.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '../../..');
const wasmPath = process.argv[2];
if (!wasmPath) {
  console.error('Usage: node review_spruce_adversarial.mjs <ui_kit.wasm>');
  process.exit(2);
}
const wasmBytes = fs.readFileSync(wasmPath);

const failures = [];
const checks = [];
async function test(name, fn) {
  try {
    await fn();
    checks.push(name);
    console.log(`PASS: ${name}`);
  } catch (err) {
    failures.push({ name, error: err?.message ?? String(err) });
    console.log(`FAIL: ${name} -> ${err?.message ?? err}`);
  }
}

function fnv1a64Init() {
  return 0xcbf29ce484222325n;
}
function fnv1a64Byte(h, b) {
  return ((h ^ BigInt(b & 0xff)) * 0x00000100000001b3n) & 0xffffffffffffffffn;
}
function fnv1a64U32(h, v) {
  const u = v >>> 0;
  h = fnv1a64Byte(h, u & 0xff);
  h = fnv1a64Byte(h, (u >>> 8) & 0xff);
  h = fnv1a64Byte(h, (u >>> 16) & 0xff);
  return fnv1a64Byte(h, (u >>> 24) & 0xff);
}
function toHex64(h) {
  return (h & 0xffffffffffffffffn).toString(16).padStart(16, '0');
}

const enc = new TextEncoder();

// 1. Rich text: grapheme clusters, combining marks, ZWJ, skin-tone, flag, RTL, IME, undo/redo, UTF-8 validity
await test('richtext: combining mark cluster navigation and backspace', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(256, 16, 16);
  const s = 'ae\u0301b'; // 'a' (1), 'e'+U+0301 (3), 'b' (1) => 5 bytes
  assert.equal(rt.insert(s), true);
  assert.equal(rt.cursor, 5);
  rt.moveCursorTo(0);
  rt.move(1); // past 'a'
  assert.equal(rt.cursor, 1);
  rt.move(1); // past 'e\u0301' as one cluster
  assert.equal(rt.cursor, 4);
  rt.move(0); // back over 'e\u0301'
  assert.equal(rt.cursor, 1);
  rt.move(1);
  assert.equal(rt.backspace(), true);
  assert.equal(rt.committedText, 'ab');
  assert.equal(rt.validate(), true);
});

await test('richtext: ZWJ emoji cluster navigation and deleteForward', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(256, 16, 16);
  const fam = '\u{1F468}\u200D\u{1F469}\u200D\u{1F467}\u200D\u{1F466}';
  const famLen = enc.encode(fam).length; // 25 bytes
  assert.equal(rt.insert('x' + fam + 'y'), true);
  rt.moveCursorTo(1);
  rt.move(1);
  assert.equal(rt.cursor, 1 + famLen, 'forward move must skip whole ZWJ family cluster');
  rt.move(0);
  assert.equal(rt.cursor, 1, 'backward move must skip whole ZWJ family cluster');
  assert.equal(rt.deleteForward(), true);
  assert.equal(rt.committedText, 'xy');
  assert.equal(rt.validate(), true);
});

await test('richtext: skin-tone modifier and regional indicator flag clusters', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(256, 16, 16);
  const wave = '\u{1F44B}\u{1F3FD}'; // 8 bytes
  const flag = '\u{1F1FA}\u{1F1F8}'; // 8 bytes
  assert.equal(rt.insert(wave + flag), true);
  rt.moveCursorTo(0);
  rt.move(1);
  assert.equal(rt.cursor, enc.encode(wave).length, 'wave+skin tone should move as one grapheme cluster');
  rt.move(1);
  assert.equal(rt.cursor, enc.encode(wave + flag).length, 'flag pair should move as one grapheme cluster');
});

await test('richtext: mid-scalar cursor clamp and reverse selection delete', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(256, 16, 16);
  assert.equal(rt.insert('aéب'), true); // 1 + 2 + 2 = 5 bytes
  rt.moveCursorTo(2); // inside 'é'
  assert.equal(rt.cursor, 1);
  rt.moveCursorTo(4); // inside 'ب'
  assert.equal(rt.cursor, 3);
  // Reverse selection: anchor=5, cursor=1
  rt.moveCursorTo(5, false);
  rt.moveCursorTo(1, true);
  assert.equal(rt.anchor, 5);
  assert.equal(rt.cursor, 1);
  assert.equal(rt.deleteSelection(), true);
  assert.equal(rt.committedText, 'a');
  assert.equal(rt.cursor, 1);
  assert.equal(rt.anchor, 1);
  assert.equal(rt.validate(), true);
});

await test('richtext: RTL detection and visual left/right swap', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(256, 16, 16);
  assert.equal(rt.insert('123 مرحبا'), true);
  assert.equal(rt.direction, 'rtl');
  rt.moveCursorTo(4);
  rt.move(9); // visual Left in RTL moves logically forward
  assert.ok(rt.cursor > 4, `expected cursor > 4 in RTL visual Left, got ${rt.cursor}`);
  const afterLeft = rt.cursor;
  rt.move(10); // visual Right in RTL moves logically backward
  assert.equal(rt.cursor, 4);
  assert.ok(afterLeft > rt.cursor);

  const rt2 = kit.createRichText(256, 16, 16);
  assert.equal(rt2.insert('hi مرحبا'), true);
  assert.equal(rt2.direction, 'ltr');
});

await test('richtext: IME preedit lifecycle and overflow preservation', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(8, 8, 8);
  assert.equal(rt.insert('hello'), true);
  assert.equal(rt.setPreedit('かな', 3), true);
  assert.equal(rt.committedText, 'hello');
  assert.equal(rt.displayText, 'helloかな');
  assert.equal(rt.preeditLen, 6);
  assert.equal(rt.preeditCursor, 3);
  assert.equal(rt.cancelPreedit(), true);
  assert.equal(rt.preeditLen, 0);
  assert.equal(rt.displayText, 'hello');

  assert.equal(rt.setPreedit('toolong', 4), true);
  const ok = rt.commitPreedit('toolong'); // exceeds cap=8
  assert.equal(ok, false);
  assert.equal(rt.committedText, 'hello');
  assert.equal(rt.preeditLen, 7, 'failed commitPreedit should not wipe active preedit');
});

await test('richtext: undo/redo ring wraparound (maxUndo=4)', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(128, 8, 4);
  const states = [''];
  for (let i = 1; i <= 7; i++) {
    assert.equal(rt.insert(String(i)), true);
    states.push(rt.committedText);
  }
  assert.equal(rt.committedText, '1234567');
  let undone = 0;
  while (rt.undo()) {
    undone++;
    assert.equal(rt.committedText, states[states.length - 1 - undone]);
  }
  assert.equal(undone, 4, 'maxUndo=4 holds 4 undo steps (+1 reserved live redo slot)');
  let redone = 0;
  while (rt.redo()) {
    redone++;
    assert.equal(rt.committedText, states[states.length - 1 - undone + redone]);
  }
  assert.equal(redone, undone);
  assert.equal(rt.committedText, '1234567');
});

await test('richtext: undo/redo roundtrip with maxUndo=1', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(128, 8, 1);
  assert.equal(rt.insert('A'), true);
  assert.equal(rt.committedText, 'A');
  assert.equal(rt.undo(), true);
  assert.equal(rt.committedText, '');
  assert.equal(rt.redo(), true);
  assert.equal(rt.committedText, 'A', 'maxUndo=1 redo must restore post-edit text A');
});

await test('richtext: invalid UTF-8 rejected by raw uikit_rt_insert', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const api = kit.api;
  const page = 65536;
  const start = api.memory.buffer.byteLength;
  api.memory.grow(2);
  const mem = () => new Uint32Array(api.memory.buffer);
  const textCap = 32, maxSpans = 4, maxUndo = 4;
  const metaWords = api.uikit_rt_meta_words(textCap, maxSpans, maxUndo) >>> 0;
  const tDesc = start;
  const tData = start + 16;
  const mDesc = tData + textCap * 4;
  const mData = mDesc + 16;
  const inData = mData + metaWords * 4;
  mem().set([tData, textCap], tDesc >> 2);
  mem().set([mData, metaWords], mDesc >> 2);
  assert.equal(api.uikit_rt_init(tDesc, mDesc, maxSpans, maxUndo), 1);

  const badSeqs = [
    [0x80],
    [0xc0, 0xaf],
    [0xed, 0xa0, 0x80],
    [0xe2, 0x82],
    [0xf4, 0x90, 0x80, 0x80],
  ];
  for (const seq of badSeqs) {
    const view = new Uint32Array(api.memory.buffer, inData, seq.length);
    seq.forEach((b, i) => { view[i] = b; });
    assert.equal(api.uikit_rt_insert(tDesc, mDesc, inData, seq.length), 0, `must reject ${seq.map(x => x.toString(16)).join(' ')}`);
  }
  assert.equal(api.uikit_rt_validate(tData, textCap, mData, metaWords), 1);
});

await test('richtext: restore rejects tampered snapshot without mutating live buffer', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(64, 8, 4);
  assert.equal(rt.insert('hello'), true);
  assert.equal(rt.toggleStyle(0, 5, STYLE.BOLD), true);
  const bad = rt.save();
  bad.meta[3] = 999; // cursor > len
  assert.throws(() => rt.restore(bad));
  assert.equal(rt.committedText, 'hello');
  assert.equal(rt.cursor, 5);
  assert.equal(rt.spanCount, 1);

  const badUtf8 = rt.save();
  badUtf8.text[0] = 0xff;
  assert.throws(() => rt.restore(badUtf8));
  assert.equal(rt.committedText, 'hello');
});

await test('richtext: span adjustments across insert/replace/delete', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const rt = kit.createRichText(128, 16, 8);
  assert.equal(rt.insert('abcdef'), true);
  assert.equal(rt.toggleStyle(1, 5, STYLE.BOLD), true);
  rt.moveCursorTo(3, false);
  assert.equal(rt.insert('XX'), true); // inside [1,5) -> [1,7)
  assert.deepEqual(rt.spans[0], { start: 1, end: 7, flags: STYLE.BOLD, linkId: 0 });
  rt.moveCursorTo(0, false);
  assert.equal(rt.insert('Z'), true); // before [1,7) -> [2,8)
  assert.deepEqual(rt.spans[0], { start: 2, end: 8, flags: STYLE.BOLD, linkId: 0 });
  rt.moveCursorTo(0, false);
  rt.moveCursorTo(10, true);
  assert.equal(rt.deleteSelection(), true); // deletes entire span
  assert.equal(rt.spanCount, 0);
});

// 2. Virtual list extreme indices & scroll clamping
await test('virtualWindow: empty, zero, negative, NaN, Infinity, 1M rows, huge overscan', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  assert.deepEqual(kit.virtualWindow(0, 36, 0, 600, 2), { first: 0, count: 0 });
  assert.deepEqual(kit.virtualWindow(100, 0, 0, 600, 2), { first: 0, count: 0 });
  assert.deepEqual(kit.virtualWindow(100, -10, 0, 600, 2), { first: 0, count: 0 });
  assert.deepEqual(kit.virtualWindow(100, 36, 0, 0, 2), { first: 0, count: 0 });
  assert.deepEqual(kit.virtualWindow(100, 36, 0, -5, 2), { first: 0, count: 0 });

  // Extreme scroll values on 1,000,000 rows
  const endWin = kit.virtualWindow(1_000_000, 36, 1e30, 720, 2);
  assert.ok(endWin.first >= 0 && endWin.first < 1_000_000);
  assert.equal(endWin.first + endWin.count, 1_000_000);
  assert.ok(endWin.count <= Math.ceil(720 / 36) + 1 + 4);

  const negWin = kit.virtualWindow(1_000_000, 36, -99999, 720, 2);
  assert.equal(negWin.first, 0);
  assert.ok(negWin.count <= Math.ceil(720 / 36) + 1 + 4);

  const nanScroll = kit.virtualWindow(1_000_000, 36, Number.NaN, 720, 2);
  assert.equal(nanScroll.first, 0);
  assert.ok(nanScroll.count > 0 && nanScroll.count <= 25);

  const infScroll = kit.virtualWindow(1_000_000, 36, Infinity, 720, 2);
  assert.equal(infScroll.first + infScroll.count, 1_000_000);

  const negInfScroll = kit.virtualWindow(1_000_000, 36, -Infinity, 720, 2);
  assert.equal(negInfScroll.first, 0);

  // NaN rowHeight / viewportHeight
  const nanRow = kit.virtualWindow(100, Number.NaN, 0, 600, 2);
  assert.deepEqual(nanRow, { first: 0, count: 0 }, 'NaN rowHeight must yield empty window');
  const nanVp = kit.virtualWindow(100, 36, 0, Number.NaN, 2);
  assert.deepEqual(nanVp, { first: 0, count: 0 }, 'NaN viewportHeight must yield empty window');

  // Huge overscan (u32 overflow check)
  const hugeOs = kit.virtualWindow(100, 36, 1000, 360, 0x80000000);
  assert.equal(hugeOs.first, 0);
  assert.equal(hugeOs.count, 100, 'huge overscan must saturate rather than wrap u32');
});

await test('layout: RTL inset mirroring, dpi snapping, and hit-test z-order', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const ltr = kit.layoutBox(0, 0, 200, 100, 4, 20, 6, 8, 1, 2, 3, 5, 2, false);
  const rtl = kit.layoutBox(0, 0, 200, 100, 4, 20, 6, 8, 1, 2, 3, 5, 2, true);
  assert.equal(ltr.x, 13);
  assert.equal(rtl.x, 22);
  assert.equal(ltr.w, rtl.w);
  const rects = [
    { x: 0, y: 0, w: 100, h: 100 },
    { x: 20, y: 20, w: 40, h: 40 },
  ];
  assert.equal(kit.hitTest(rects, 30, 30), 2);
  assert.equal(kit.hitTest(rects, 5, 5), 1);
  assert.equal(kit.hitTest(rects, 150, 150), 0);
});

// 3. Widgets: modal focus trap, escape/restore, nested modals, snapshot length check
await test('widgets: modal focus trap, disabled/tab0 rejection, escape restore', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const w = kit.createWidgets(16);
  w.setNode(0, { id: 1, role: WIDGET_ROLE.Button, tab: 1 });
  w.setNode(1, { id: 2, role: WIDGET_ROLE.Button, tab: 2 });
  w.setNode(2, { id: 10, role: WIDGET_ROLE.Dialog, flags: 0, value: 0, tab: 0 });
  w.setNode(3, { id: 11, parent: 10, role: WIDGET_ROLE.Button, tab: 1 });
  w.setNode(4, { id: 12, parent: 10, role: WIDGET_ROLE.Button, tab: 2 });
  w.setNode(5, { id: 13, parent: 10, role: WIDGET_ROLE.Button, flags: WIDGET_FLAG.DISABLED, tab: 3 });
  w.setNode(6, { id: 14, parent: 10, role: WIDGET_ROLE.Label, tab: 0 });

  assert.equal(w.setFocus(1), true);
  assert.equal(w.focusedId, 1);

  // Open modal
  w.setNode(2, { id: 10, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, tab: 0 });
  assert.equal(w.activeModalId, 10);
  assert.equal(w.setFocus(1), false, 'cannot focus outside open modal');
  assert.equal(w.setFocus(13), false, 'cannot focus disabled widget');
  assert.equal(w.setFocus(14), false, 'cannot focus tab=0 widget');
  assert.equal(w.tabNext(), 11);
  assert.equal(w.tabNext(), 12);
  assert.equal(w.tabNext(), 11, 'Tab must wrap inside modal');
  assert.equal(w.tabNext(true), 12, 'Shift+Tab must wrap inside modal');
  assert.equal(w.escapeModal(), 10);
  assert.equal(w.activeModalId, 0);
  assert.equal(w.focusedId, 1, 'Escape must restore previous focus');
});

await test('widgets: closing modal via setNode(value=0) restores previous focus', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const w = kit.createWidgets(8);
  w.setNode(0, { id: 1, role: WIDGET_ROLE.Button, tab: 1 });
  w.setNode(1, { id: 10, role: WIDGET_ROLE.Dialog, flags: 0, value: 0, tab: 0 });
  w.setNode(2, { id: 11, parent: 10, role: WIDGET_ROLE.Button, tab: 1 });
  assert.equal(w.setFocus(1), true);
  w.setNode(1, { id: 10, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, tab: 0 });
  assert.equal(w.setFocus(11), true);
  // Close via setNode rather than escapeModal
  w.setNode(1, { id: 10, role: WIDGET_ROLE.Dialog, flags: 0, value: 0, tab: 0 });
  assert.equal(w.activeModalId, 0);
  assert.equal(w.focusedId, 1, 'closing modal via setNode must restore focus to opener');
});

await test('widgets: restore rejects wrong-length snapshot', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const w = kit.createWidgets(4);
  w.setNode(0, { id: 1, role: WIDGET_ROLE.Button, tab: 1 });
  assert.throws(() => w.restore(new Uint32Array(4)), 'short snapshot must throw');
});

// 4. Replay divergence detection & independent FNV-1a64 oracle
await test('replay: independent FNV-1a64 oracle, tamper detection across all words, compare()', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  const r = kit.createReplay(7, 8, 0x11223344, 0x55667788);
  let h = fnv1a64Init();
  for (const w of [0x534c5531, 1, 7, 0x11223344, 0x55667788]) h = fnv1a64U32(h, w);

  const evs = [
    [10, REPLAY_EVENT.FILTER, 1, 0, 2, 0, 0],
    [25, REPLAY_EVENT.SELECT, 1, 42, 0, 0, 0],
    [40, REPLAY_EVENT.EDIT, 42, 999, 0, 0, 1],
  ];
  for (const ev of evs) {
    r.push(...ev);
    for (const w of ev) h = fnv1a64U32(h, w);
  }
  assert.equal(r.validate(), true);
  assert.equal(r.checksumHex, toHex64(h), 'checksum must match independent FNV-1a64');

  const clean = r.save();
  // Tamper every header word (0..8) and every event word (10..17)
  const tamperIndices = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15, 16, 17];
  for (const idx of tamperIndices) {
    const bad = clean.slice();
    bad[idx] = (bad[idx] ^ 1) >>> 0;
    assert.throws(() => r.load(bad), `tampered word ${idx} must be rejected`);
    assert.equal(r.checksumHex, toHex64(h), 'failed load must not mutate live journal');
    assert.equal(r.eventCount, 3);
  }

  // Compare identical, divergent event, truncated prefix, mismatched seed/app
  const rSame = kit.createReplay(7, 8, 0x11223344, 0x55667788);
  for (const ev of evs) rSame.push(...ev);
  assert.equal(r.compare(rSame), 0);

  const rDiff = kit.createReplay(7, 8, 0x11223344, 0x55667788);
  rDiff.push(...evs[0]);
  rDiff.push(25, REPLAY_EVENT.SELECT, 1, 43, 0, 0, 0);
  rDiff.push(...evs[2]);
  assert.equal(r.compare(rDiff), 2, 'divergence at 0-based event 1 must report 2');

  const rShort = kit.createReplay(7, 8, 0x11223344, 0x55667788);
  rShort.push(...evs[0]);
  assert.equal(r.compare(rShort), 2, 'truncated prefix must report len+1');

  const rOtherApp = kit.createReplay(8, 8, 0x11223344, 0x55667788);
  assert.equal(r.compare(rOtherApp), 0xffffffff);
});

// 5. Form validation edge cases
await test('form: Arabic-Indic/Persian digits, i32 bounds, email, url, slug', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  assert.equal(kit.validateInt('١٢٣', 0, 200, true), FORM_ERR.OK);
  assert.equal(kit.validateInt('۱۲۳', 0, 200, true), FORM_ERR.OK);
  assert.equal(kit.validateInt('-2147483648', -2147483648, 2147483647, true), FORM_ERR.OK);
  assert.equal(kit.validateInt('2147483648', -2147483648, 2147483647, true), FORM_ERR.ABOVE_MAX);
  assert.equal(kit.validateInt('-2147483649', -2147483648, 2147483647, true), FORM_ERR.BELOW_MIN);

  assert.equal(kit.validateEmail('a@b.c', true), FORM_ERR.OK);
  for (const bad of ['a..b@c.com', 'a@b..c', '.a@b.com', 'a@b.com.', 'a@b', 'a@b@c.com']) {
    assert.equal(kit.validateEmail(bad, true), FORM_ERR.BAD_EMAIL, `bad email: ${bad}`);
  }
  assert.equal(kit.validateUrl('https://example.com', true), FORM_ERR.OK);
  assert.equal(kit.validateUrl('/relative/path', true), FORM_ERR.OK);
  for (const bad of ['//evil.com', '/\\evil.com', 'javascript:alert(1)', 'http://']) {
    assert.equal(kit.validateUrl(bad, true), FORM_ERR.BAD_URL, `bad url: ${bad}`);
  }
  assert.equal(kit.validateSlug('valid-slug-1', true), FORM_ERR.OK);
  for (const bad of ['-a', 'a-', 'a--b', 'Upper', 'a_b']) {
    assert.equal(kit.validateSlug(bad, true), FORM_ERR.BAD_SLUG, `bad slug: ${bad}`);
  }
});

// 6. Charts, animation, search
await test('charts, animation, and search edge cases', async () => {
  const kit = await UiKitCore.create(wasmBytes);
  assert.deepEqual(kit.chartBars([], 200, 100), { rects: [], stats: { min: 0, max: 0, sum: 0, mean: 0 } });
  const hist = kit.chartHistogram([-5, 0, 5, 10, 15], 4, 0, 10);
  assert.equal(hist.reduce((a, b) => a + b, 0), 5);
  assert.deepEqual(kit.chartArcs([0, 0]).map(a => a.sweep), [0, 0]);
  const snap = kit.springStep(0, 10, 100, 180, 22, 16667, true);
  assert.deepEqual(snap, { pos: 100, vel: 0, settled: true });
  assert.equal(kit.easeOutCubic(Number.NaN), 0);
  assert.deepEqual(kit.searchRecords(['Alpha', 'مرحبا', 'Beta'], 'ALP', false), [0]);
  assert.deepEqual(kit.searchRecords(['Alpha', 'مرحبا', 'Beta'], 'مرح', false), [1]);
  assert.deepEqual(kit.searchRecords(['abcdef'], 'adf', true), [0]);
  assert.deepEqual(kit.searchRecords(['a', 'b', 'c'], '', false, 2), [0, 1]);
});

// 7. Ledger 1M rows + history wraparound + tamper rejection
await test('ledger: 1,000,000 rows, filter, 130 edits undo wraparound, tamper rejection', async () => {
  const ledger = await Ledger.create(wasmBytes, 1_000_000);
  assert.equal(ledger.count, 1_000_000);
  assert.ok(ledger.memoryBytes <= 4_200_000, `unexpected memoryBytes ${ledger.memoryBytes}`);
  assert.equal(ledger.search(0, 3), true);
  const page = ledger.page(100, 5);
  assert.equal(page.length, 5);
  assert.ok(page.every(r => (r.id - 1) % 6 + 1 === 3));
  assert.equal(ledger.select(0), true);
  const origId = ledger.selected;
  const origVal = ledger.value(origId);
  for (let i = 1; i <= 130; i++) {
    assert.equal(ledger.edit(i), true);
  }
  let undoCount = 0;
  while (ledger.undo()) undoCount++;
  assert.equal(undoCount, 128);
  assert.equal(ledger.value(origId), 2, 'after 130 edits and 128 undos, value should be 2');
  let redoCount = 0;
  while (ledger.redo()) redoCount++;
  assert.equal(redoCount, 128);
  assert.equal(ledger.value(origId), 130);
  const good = ledger.save();
  const bad = good.slice();
  bad[0] ^= 1;
  assert.throws(() => ledger.restore(bad));
  assert.equal(ledger.value(origId), 130);
  assert.notEqual(origVal, -1);
});

// 8. Cross-app shared core verification across all 7 apps in apps/ledger_ui
await test('cross-app: all 7 apps share packages/ui_kit/web without per-app Wasm forks', async () => {
  const apps = ['index', 'notes', 'forms', 'charts', 'tasks', 'settings', 'reader'];
  const jsFiles = ['app.mjs', 'notes.mjs', 'forms.mjs', 'charts.mjs', 'tasks.mjs', 'settings.mjs', 'reader.mjs'];
  const sharedModules = fs.readdirSync(path.join(repoRoot, 'packages/ui_kit/web')).filter(f => f.endsWith('.mjs'));
  for (const mod of sharedModules) {
    assert.equal(
      fs.existsSync(path.join(repoRoot, 'apps/ledger_ui', mod)),
      false,
      `apps/ledger_ui must not fork shared module ${mod}`
    );
  }
  for (const app of apps) {
    const html = fs.readFileSync(path.join(repoRoot, 'apps/ledger_ui', `${app}.html`), 'utf8');
    assert.ok(html.length > 0, `missing ${app}.html`);
  }
  for (const file of jsFiles) {
    const src = fs.readFileSync(path.join(repoRoot, 'apps/ledger_ui', file), 'utf8');
    assert.ok(
      /from\s+['"]\.\/core\.mjs['"]/.test(src),
      `${file} must import shared core.mjs from packages/ui_kit/web`
    );
    assert.equal(/WebAssembly\.instantiate/.test(src), false, `${file} must not fork Wasm instantiation`);
  }
});

console.log(`\nSummary: ${checks.length} passed, ${failures.length} failed`);
if (failures.length > 0) {
  for (const f of failures) console.log(`  - ${f.name}: ${f.error}`);
  process.exit(1);
}
