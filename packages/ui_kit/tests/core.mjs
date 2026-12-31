import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {UiKitCore, WIDGET_ROLE, WIDGET_FLAG, STYLE, REPLAY_EVENT, FORM_ERR, THEME} from '../web/core.mjs';

// Failing-first & contract suite for reusable packages/ui_kit Slime core.
// Run: node packages/ui_kit/tests/core.mjs <path-to-ui_kit.wasm>
const wasmPath = process.argv[2];
if (!wasmPath) throw new Error('Usage: node packages/ui_kit/tests/core.mjs <ui_kit.wasm>');
const bytes = await readFile(wasmPath);
const core = await UiKitCore.create(bytes);

// 1. Virtual window at 100k and 1M rows (strictly bounded by viewport).
for (const total of [100_000, 1_000_000]) {
  const win = core.virtualWindow(total, 62.4, 0, 800, 2);
  assert.equal(win.first, 0);
  assert.ok(win.count <= Math.ceil(800 / 62.4) + 1 + 4);
  const tail = core.virtualWindow(total, 62.4, total * 62.4, 800, 1);
  assert.ok(tail.first + tail.count <= total);
  assert.ok(tail.count <= Math.ceil(800 / 62.4) + 1 + 2);
}

// 2. Flexible layout with safe-area insets, DPR snapping, RTL mirroring, hit-testing.
const boxLtr = core.layoutBox(0, 0, 390, 844, 10, 12, 14, 16, 44, 0, 34, 0, 3, false);
assert.equal(boxLtr.x, 16);
assert.equal(boxLtr.y, 54);
assert.equal(boxLtr.w, 362);
assert.equal(boxLtr.h, 742);
const boxRtl = core.layoutBox(0, 0, 390, 844, 10, 12, 14, 16, 44, 0, 34, 0, 3, true);
assert.equal(boxRtl.x, 12); // left/right mirrored in RTL

const flexLtr = core.layoutFlex([100, 50, 50], [1, 0, 2], [40, 50, 50], [400, 200, 400], 0, 0, 400, 40, 10, 'row', 'stretch', 'start', false, 2);
assert.equal(flexLtr.length, 3);
assert.ok(Math.abs(flexLtr[0].x - 0) < 0.5);
assert.ok(flexLtr[0].w > 100 && flexLtr[2].w > flexLtr[0].w);
assert.ok(flexLtr[2].x + flexLtr[2].w <= 400.5);
const flexRtl = core.layoutFlex([100, 50, 50], [1, 0, 2], [40, 50, 50], [400, 200, 400], 0, 0, 400, 40, 10, 'row', 'stretch', 'start', true, 2);
assert.ok(flexRtl[0].x > flexRtl[2].x); // mirrored horizontally
assert.equal(core.hitTest(flexLtr, flexLtr[1].x + 2, 10), 2); // 1-based hit index
assert.equal(core.hitTest(flexLtr, 999, 999), 0);

const grid = core.layoutGrid(5, 2, 0, 0, 210, 40, 10, 8, false, 2);
assert.equal(grid.length, 5);
assert.equal(grid[0].w, 100);
assert.equal(grid[1].x, 110);
assert.equal(grid[2].y, 48);
const gridRtl = core.layoutGrid(5, 2, 0, 0, 210, 40, 10, 8, true, 2);
assert.equal(gridRtl[0].x, 110);
assert.equal(gridRtl[1].x, 0);

// 3. Retained widget tree, focus traversal, modal trap, theme WCAG contrast.
const w = core.createWidgets(16);
w.setNode(0, {id: 1, parent: 0, role: WIDGET_ROLE.Button, flags: 0, value: 0, min: 0, max: 1, tab: 1});
w.setNode(1, {id: 2, parent: 0, role: WIDGET_ROLE.Button, flags: WIDGET_FLAG.DISABLED, value: 0, min: 0, max: 1, tab: 2});
w.setNode(2, {id: 3, parent: 0, role: WIDGET_ROLE.TextBox, flags: 0, value: 0, min: 0, max: 100, tab: 3});
w.setNode(3, {id: 4, parent: 0, role: WIDGET_ROLE.Tab, flags: WIDGET_FLAG.SELECTED, value: 0, min: 0, max: 2, tab: 4});
w.setFocus(1);
assert.equal(w.tabNext(false), 3); // skips disabled node 2
assert.equal(w.tabNext(false), 4);
assert.equal(w.tabNext(false), 1); // wraps
assert.equal(w.tabNext(true), 4); // Shift+Tab wraps backward
// Modal dialog traps focus strictly inside its descendants until dismissed.
w.setNode(4, {id: 10, parent: 0, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, min: 0, max: 1, tab: 0});
w.setNode(5, {id: 11, parent: 10, role: WIDGET_ROLE.Button, flags: 0, value: 0, min: 0, max: 1, tab: 1});
w.setNode(6, {id: 12, parent: 10, role: WIDGET_ROLE.Button, flags: 0, value: 0, min: 0, max: 1, tab: 2});
w.setFocus(11);
assert.equal(w.tabNext(false), 12);
assert.equal(w.tabNext(false), 11); // stays inside modal!
assert.equal(w.tabNext(true), 12);
assert.ok(w.escapeModal() === 10);
assert.equal(w.focusedId, 4); // restores prior focus!

// Theme contrast check (text on bg & surface >= 4.5:1 AA, high-contrast >= 7:1 AAA).
function lum(rgba) {
  const c = [(rgba >>> 24) & 255, (rgba >>> 16) & 255, (rgba >>> 8) & 255].map(v => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
function contrast(a, b) {
  const la = lum(a), lb = lum(b);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}
for (const [name, id, minRatio] of [
  ['light', THEME.Light, 4.5],
  ['dark', THEME.Dark, 4.5],
  ['hc-light', THEME.HighContrastLight, 7.0],
  ['hc-dark', THEME.HighContrastDark, 7.0],
]) {
  const fg = core.themeColor(id, 1); // ink
  const bg = core.themeColor(id, 0); // bg
  const paper = core.themeColor(id, 2); // paper/surface
  assert.ok(contrast(fg, bg) >= minRatio, `${name} ink/bg contrast too low`);
  assert.ok(contrast(fg, paper) >= minRatio, `${name} ink/paper contrast too low`);
}

// 4. Rich text editor: UTF-8, combining cluster, RTL, spans, IME preedit/cancel/commit, undo/redo.
const rt = core.createRichText(4096, 64, 32);
rt.insert('Cafe\u0301 '); // combining acute accent on 'e'
assert.equal(rt.text, 'Cafe\u0301 ');
rt.toggleStyle(0, 6, STYLE.BOLD);
assert.equal(rt.validate(), true);
assert.equal(rt.spans.length, 1);
assert.equal(rt.spans[0].flags, STYLE.BOLD);
rt.insert('مرحبا'); // Arabic RTL inside LTR-led text keeps base LTR direction
assert.equal(rt.direction, 'ltr');
rt.setPreedit('とうきょう', 3);
assert.equal(rt.committedText, 'Cafe\u0301 مرحبا');
assert.equal(rt.displayText, 'Cafe\u0301 مرحباとうきょう');
assert.equal(rt.undoDepth, 2); // preedit did not pollute undo
rt.cancelPreedit();
assert.equal(rt.displayText, 'Cafe\u0301 مرحبا');
rt.setPreedit('とうきょう', 5);
rt.commitPreedit('東京');
assert.equal(rt.committedText, 'Cafe\u0301 مرحبا東京');
assert.equal(rt.undoDepth, 3);
assert.equal(rt.undo(), true);
assert.equal(rt.committedText, 'Cafe\u0301 مرحبا');
assert.equal(rt.redo(), true);
assert.equal(rt.committedText, 'Cafe\u0301 مرحبا東京');
// Backspace over '京' deletes full 3-byte scalar; delete over 'e\u0301' removes whole combining cluster.
assert.equal(rt.backspace(), true);
assert.equal(rt.committedText, 'Cafe\u0301 مرحبا東');
rt.moveCursorTo(6); // right after 'e\u0301'
assert.equal(rt.backspace(), true);
assert.equal(rt.committedText, 'Caf مرحبا東');
// Span shifted cleanly after earlier deletion.
assert.equal(rt.spans[0].end, 3);

const rtlRt = core.createRichText(1024, 16, 8);
rtlRt.insert('مَرْحَبًا'); // Arabic with combining harakat
assert.equal(rtlRt.direction, 'rtl');
assert.equal(rtlRt.backspace(), true); // deletes final tanwin+alif cluster cleanly
assert.ok(rtlRt.committedText.length > 0 && rtlRt.validate());

// 5. Form validation including Arabic-Indic digits.
assert.equal(core.validateInt('٤٢', 0, 9999, true), FORM_ERR.OK);
assert.equal(core.validateInt('۱۰۰۰۰', 0, 9999, true), FORM_ERR.ABOVE_MAX);
assert.equal(core.validateInt('', 0, 9999, true), FORM_ERR.REQUIRED);
assert.equal(core.validateInt('-5', 0, 9999, true), FORM_ERR.BELOW_MIN);
assert.equal(core.validateInt('12x', 0, 9999, true), FORM_ERR.NOT_INT);
assert.equal(core.validateEmail('author@slime.dev'), FORM_ERR.OK);
assert.equal(core.validateEmail('bad..addr@example.com'), FORM_ERR.BAD_EMAIL);
assert.equal(core.validateEmail('missing-at.dev'), FORM_ERR.BAD_EMAIL);
assert.equal(core.validateSlug('field-note-01'), FORM_ERR.OK);
assert.equal(core.validateSlug('-Bad_Slug'), FORM_ERR.BAD_SLUG);
assert.equal(core.validateHexColor('#07684d'), FORM_ERR.OK);
assert.equal(core.validateHexColor('#zzz'), FORM_ERR.BAD_HEX_COLOR);
assert.equal(core.validateUrl('https://slime.dev/docs'), FORM_ERR.OK);
assert.equal(core.validateUrl('javascript:alert(1)'), FORM_ERR.BAD_URL);
assert.equal(core.validateMatch('secret-1', 'secret-1'), FORM_ERR.OK);
assert.equal(core.validateMatch('secret-1', 'secret-2'), FORM_ERR.MISMATCH);
assert.equal(core.validateLength('ab', 3, 10), FORM_ERR.TOO_SHORT);
assert.equal(core.validateLength('abcdefghijk', 3, 10), FORM_ERR.TOO_LONG);

// 6. Chart geometry + stats.
const bars = core.chartBars([10, 40, 25, 80, 0, 60], 300, 120, 8, false, 3);
assert.equal(bars.rects.length, 6);
assert.equal(bars.stats.min, 0);
assert.equal(bars.stats.max, 80);
assert.equal(bars.stats.sum, 215);
assert.equal(bars.rects[3].flags, 1); // active bar
const barsRtl = core.chartBars([10, 40, 25, 80, 0, 60], 300, 120, 8, true, 3);
assert.ok(barsRtl.rects[0].x > barsRtl.rects[5].x);
const hist = core.chartHistogram([1, 2, 5, 11, 15, 29, 30], 3, 0, 30);
assert.deepEqual(hist, [3, 2, 2]);
const line = core.chartLine([0, 50, 100], 200, 100, 10);
assert.equal(line.length, 3);
assert.ok(line[0].y > line[2].y);

// 7. Deterministic animation spring + reduced motion.
const snapped = core.springStep(0, 10, 100, 180, 24, 16667, true);
assert.equal(snapped.pos, 100);
assert.equal(snapped.settled, true);
let sp = {pos: 0, vel: 0, settled: false};
for (let i = 0; i < 180; i++) sp = core.springStep(sp.pos, sp.vel, 100, 220, 26, 8333, false);
assert.ok(Math.abs(sp.pos - 100) < 0.05 && sp.settled);
assert.ok(core.easeOutCubic(0) === 0 && core.easeOutCubic(1) === 1 && core.easeOutCubic(0.5) > 0.8);

// 8. Broad case-insensitive substring + fuzzy search.
const corpus = ['Field notebook #000001', 'Graph pad #000002', 'Pencil set #000003', 'Ink bottle #000004', 'Arabic دفتر ميداني'];
const sub = core.searchRecords(corpus, 'ink', false);
assert.deepEqual(sub, [3]);
const fuzzy = core.searchRecords(corpus, 'fnb', true);
assert.deepEqual(fuzzy, [0]);
const arSub = core.searchRecords(corpus, 'دفتر', false);
assert.deepEqual(arSub, [4]);

// 9. Deterministic recording & replay + negative tamper/truncation controls.
const j1 = core.createReplay(1, 64, 0x12345678, 0x9abcdef0);
j1.push(0, REPLAY_EVENT.SELECT, 1, 99999, 0, 0, 0);
j1.push(8, REPLAY_EVENT.EDIT, 1, 777, 0, 0, 0);
j1.push(16, REPLAY_EVENT.THEME, 0, THEME.Dark, 0, 0, 0);
j1.push(24, REPLAY_EVENT.LOCALE, 0, 1, 0, 0, 0);
j1.push(32, REPLAY_EVENT.UNDO, 1, 0, 0, 0, 0);
assert.equal(j1.validate(), true);
const j2 = core.createReplay(1, 64, 0x12345678, 0x9abcdef0);
j2.load(j1.save());
assert.equal(j1.checksumHex, j2.checksumHex);
assert.equal(j1.compare(j2), 0); // identical

// Tamper control: flipping a single bit in event payload MUST fail validation and never silently pass.
const tampered = j1.save();
tampered[20] ^= 1;
assert.throws(() => j2.load(tampered));
assert.equal(j2.checksumHex, j1.checksumHex); // live journal preserved

// Divergence control: different event returns 1-based diverging event index.
const j3 = core.createReplay(1, 64, 0x12345678, 0x9abcdef0);
j3.push(0, REPLAY_EVENT.SELECT, 1, 99999, 0, 0, 0);
j3.push(8, REPLAY_EVENT.EDIT, 1, 888, 0, 0, 0);
assert.equal(j1.compare(j3), 2);

// 10. Regression controls for review findings (PR #494):
// (a) max_undo=1 roundtrip preserves 'A' on redo.
const rtOne = core.createRichText(64, 4, 1);
assert.equal(rtOne.insert('A'), true);
assert.equal(rtOne.undo(), true);
assert.equal(rtOne.committedText, '');
assert.equal(rtOne.redo(), true);
assert.equal(rtOne.committedText, 'A');
assert.equal(rtOne.insert('B'), true);
assert.equal(rtOne.undo(), true);
assert.equal(rtOne.committedText, 'A');
assert.equal(rtOne.redo(), true);
assert.equal(rtOne.committedText, 'AB');

// (b) failed commitPreedit/insert/setPreedit preserves active preedit.
const rtSmall = core.createRichText(4, 2, 4);
assert.equal(rtSmall.insert('ab'), true);
assert.equal(rtSmall.setPreedit('日本語', 3), true);
const preLen = rtSmall.preeditLen;
assert.ok(preLen > 0);
assert.equal(rtSmall.commitPreedit('toolong'), false);
assert.equal(rtSmall.preeditLen, preLen);
assert.equal(rtSmall.displayText, 'ab日本語');
assert.equal(rtSmall.insert('toolong'), false);
assert.equal(rtSmall.displayText, 'ab日本語');

// (c) NaN row_h/viewport_h rejected and huge overscan clamped without u32 overflow.
assert.deepEqual(core.virtualWindow(100, NaN, 0, 500, 2), {first: 0, count: 0});
assert.deepEqual(core.virtualWindow(100, 40, 0, NaN, 2), {first: 0, count: 0});
assert.deepEqual(core.virtualWindow(100, 40, 0, 500, 0x80000000), {first: 0, count: 100});
assert.deepEqual(core.virtualWindow(100, 40, 0, 500, 0xffffffff), {first: 0, count: 100});
assert.deepEqual(core.virtualWindow(100, 40, 0, 500, 0x7fffffff), {first: 0, count: 100});

// (d) Closing modal via setNode restores focus, nested modal restores outer modal/focus,
//     and widgets.restore rejects wrong-length snapshots.
const wm = core.createWidgets(16);
wm.setNode(0, {id: 1, parent: 0, role: WIDGET_ROLE.Button, tab: 1});
wm.setNode(1, {id: 2, parent: 0, role: WIDGET_ROLE.Button, tab: 2});
wm.setFocus(1);
wm.setNode(2, {id: 10, parent: 0, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, tab: 0});
wm.setNode(3, {id: 11, parent: 10, role: WIDGET_ROLE.Button, tab: 1});
wm.setFocus(11);
wm.setNode(4, {id: 20, parent: 10, role: WIDGET_ROLE.Dialog, flags: WIDGET_FLAG.MODAL, value: 1, tab: 0});
wm.setNode(5, {id: 21, parent: 20, role: WIDGET_ROLE.Button, tab: 1});
wm.setFocus(21);
wm.setNode(4, {id: 20, parent: 10, role: WIDGET_ROLE.Dialog, flags: 0, value: 0, tab: 0});
assert.equal(wm.activeModalId, 10);
assert.equal(wm.focusedId, 11);
wm.setNode(2, {id: 10, parent: 0, role: WIDGET_ROLE.Dialog, flags: 0, value: 0, tab: 0});
assert.equal(wm.activeModalId, 0);
assert.equal(wm.focusedId, 1);
assert.throws(() => wm.restore(new Uint32Array(4)));

// (e) Skin-tone modifier & regional indicator flag pairs stay intact as single grapheme clusters.
const rtEmoji = core.createRichText(128, 4, 8);
assert.equal(rtEmoji.insert('👋🏽🇺🇸🇯🇵'), true);
rtEmoji.moveCursorTo(0);
rtEmoji.move(1);
assert.equal(rtEmoji.cursor, 8); // full wave + medium skin tone
rtEmoji.move(1);
assert.equal(rtEmoji.cursor, 16); // full US flag pair
rtEmoji.move(1);
assert.equal(rtEmoji.cursor, 24); // full JP flag pair
rtEmoji.move(0);
assert.equal(rtEmoji.cursor, 16);
rtEmoji.move(0);
assert.equal(rtEmoji.cursor, 8);
rtEmoji.move(0);
assert.equal(rtEmoji.cursor, 0);
assert.equal(rtEmoji.validate(), true);

console.log({
  status: 'ok',
  replayChecksum: j1.checksumHex,
  wasmBytes: bytes.byteLength,
});
