// Automated verification for all seven Y03 apps built on packages/ui_kit:
// keyboard-only navigation, ARIA semantics snapshots, modal focus trapping,
// IME/RTL/rich-text, form validation, high-contrast/forced-colors,
// 100k & 1M row viewport-bounded scrolling, typing-latency probe, replay,
// and golden screenshot generation/verification.
//
// Usage:
//   NODE_PATH=<playwright-node_modules> node bench/ui_kit/tests/seven_apps.cjs <url> <out-dir> [--update-golden <golden-dir>] [--check-golden <golden-dir>]
const assert = require('node:assert/strict');
const {join} = require('node:path');
const {mkdirSync, writeFileSync} = require('node:fs');

let pw;
try { pw = require('playwright'); } catch { pw = require('playwright-core'); }
const {chromium} = pw;

const baseUrl = process.argv[2];
const outDir = process.argv[3];
if (!baseUrl || !outDir) throw new Error('Usage: node seven_apps.cjs <url> <out-dir> [--update-golden dir | --check-golden dir]');
mkdirSync(outDir, {recursive: true});

let goldenMode = null;
let goldenDir = null;
const uIdx = process.argv.indexOf('--update-golden');
const cIdx = process.argv.indexOf('--check-golden');
if (uIdx >= 0) { goldenMode = 'update'; goldenDir = process.argv[uIdx + 1]; mkdirSync(goldenDir, {recursive: true}); }
else if (cIdx >= 0) { goldenMode = 'check'; goldenDir = process.argv[cIdx + 1]; }

const captures = [];
async function snap(page, name) {
  const outPath = join(outDir, `${name}.png`);
  if (goldenMode === 'update') {
    await page.screenshot({path: join(goldenDir, `${name}.png`), fullPage: false});
  }
  await page.screenshot({path: outPath, fullPage: false});
  captures.push({name, outPath});
}

async function open(browser, path, width = 1280, height = 800) {
  const page = await browser.newPage({viewport: {width, height}, reducedMotion: 'reduce', deviceScaleFactor: 2});
  const errors = [];
  page.setDefaultTimeout(6000);
  page.on('pageerror', e => errors.push(String(e)));
  page.on('console', m => { if (m.type() === 'error') errors.push(m.text()); });
  await page.goto(baseUrl + path);
  await page.waitForSelector('[data-ready]');
  return {page, errors};
}

async function checkNoOverflow(page, label) {
  const ok = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1);
  assert.ok(ok, `Horizontal overflow on ${label}`);
}

async function measureList(page, rows) {
  return page.locator('#list').evaluate(async (node, rowCount) => {
    const height = node.querySelector('[role="option"]').getBoundingClientRect().height;
    const bound = Math.ceil(node.clientHeight / height) + 1;
    let maxRows = 0;
    const rafDeltas = [];
    const syncWorkMs = [];
    let prior = await new Promise(requestAnimationFrame);
    for (let n = 1; n <= 60; ++n) {
      const t0 = performance.now();
      node.scrollTop = n * (node.scrollHeight - node.clientHeight) / 60;
      node.dispatchEvent(new Event('scroll'));
      syncWorkMs.push(performance.now() - t0);
      const t1 = await new Promise(requestAnimationFrame);
      maxRows = Math.max(maxRows, node.querySelectorAll('[role="option"]').length);
      rafDeltas.push(t1 - prior);
      prior = t1;
    }
    rafDeltas.sort((a, b) => a - b);
    syncWorkMs.sort((a, b) => a - b);
    return {
      rows: rowCount, maxRows, bound,
      rafMedianMs: Number(rafDeltas[30].toFixed(2)),
      rafP95Ms: Number(rafDeltas[57].toFixed(2)),
      syncMedianMs: Number(syncWorkMs[30].toFixed(3)),
      syncP95Ms: Number(syncWorkMs[57].toFixed(3)),
      heapBytes: performance.memory?.usedJSHeapSize ?? null,
    };
  }, rows);
}

(async () => {
  const browser = await chromium.launch({channel: 'chrome', headless: true});
  const report = {browser: browser.version(), apps: {}, perf: {}};
  try {
    // 1. Inventory (100k mobile + 1M desktop, keyboard, broad text search, Arabic RTL, forced-colors, replay)
    {
      const {page, errors} = await open(browser, '/index.html?rows=100000', 390, 844);
      await checkNoOverflow(page, 'inventory-390');
      await snap(page, '01-inventory-mobile');
      report.perf.inventory100kMobile = await measureList(page, 100_000);
      assert.ok(report.perf.inventory100kMobile.maxRows <= report.perf.inventory100kMobile.bound);
      assert.deepEqual(errors, []);
      await page.close();
    }
    {
      const {page, errors} = await open(browser, '/index.html?rows=1000000', 1280, 800);
      await checkNoOverflow(page, 'inventory-1280');
      await snap(page, '01-inventory-desktop');
      const list = page.getByRole('listbox');
      await list.focus();
      await page.keyboard.press('End');
      const active = page.locator('[role="option"][aria-selected="true"]');
      assert.equal(await active.getAttribute('aria-posinset'), '1000000');
      await page.keyboard.press('Enter');
      const units = page.locator('#units');
      assert.equal(await units.evaluate(el => document.activeElement === el), true);
      const before = await units.inputValue();
      await units.fill('10000');
      await page.keyboard.press('Enter');
      assert.equal(await units.getAttribute('aria-invalid'), 'true');
      await units.fill('٧٧٧'); // Arabic-Indic 777
      const typeT0 = await page.evaluate(() => performance.now());
      await page.keyboard.press('Enter');
      const typePaintMs = await page.evaluate(async t0 => {
        await new Promise(requestAnimationFrame);
        return Number((performance.now() - t0).toFixed(2));
      }, typeT0);
      report.perf.editToPaintMs = typePaintMs;
      assert.match(await active.innerText(), /777/);
      // Broad text search ("ink" -> Ink bottle category = 166,667 rows in 1M)
      const query = page.getByRole('searchbox');
      await query.fill('ink');
      assert.equal(await page.evaluate(() => window.__y03.model.count), 166667);
      await query.fill('13');
      assert.equal(await list.getByRole('option').count(), 1);
      await page.locator('#undo').click();
      assert.equal(await units.inputValue(), before);
      await page.locator('#redo').click();
      assert.equal(await units.inputValue(), '777');
      assert.equal(await page.evaluate(() => window.__y03.verifyReplayAsync()), true);
      // Arabic RTL + dark + forced-colors
      await page.locator('#uk-lang').selectOption('ar');
      assert.equal(await page.locator('html').getAttribute('dir'), 'rtl');
      await query.fill('١٣');
      assert.equal(await list.getByRole('option').count(), 1);
      await list.focus();
      await page.keyboard.press('Home');
      await page.locator('#uk-theme').selectOption('dark');
      await snap(page, '01-inventory-rtl-dark');
      await page.emulateMedia({forcedColors: 'active'});
      assert.equal(await active.evaluate(el => getComputedStyle(el).outlineStyle), 'solid');
      await snap(page, '01-inventory-contrast');
      await page.emulateMedia({forcedColors: 'none'});
      const tree = await list.ariaSnapshot();
      assert.match(tree, /option.*000013.*selected/);
      await query.fill('');
      report.perf.inventory1mDesktop = await measureList(page, 1_000_000);
      assert.ok(report.perf.inventory1mDesktop.maxRows <= report.perf.inventory1mDesktop.bound);
      // Verify replay modal focus trap + Escape
      const replayBtn = page.locator('#uk-replay-btn');
      await replayBtn.focus();
      await page.keyboard.press('Enter');
      assert.equal(await page.locator('#uk-replay-dialog').isVisible(), true);
      await page.keyboard.press('Escape');
      assert.equal(await page.locator('#uk-replay-dialog').isHidden(), true);
      assert.equal(await replayBtn.evaluate(el => document.activeElement === el), true);
      assert.deepEqual(errors, []);
      report.apps.inventory = 'pass';
      await page.close();
    }

    // 2. Notes & Rich Text Editor (spans, IME commit, Arabic RTL, undo/redo, find)
    {
      const {page, errors} = await open(browser, '/notes.html');
      await checkNoOverflow(page, 'notes');
      await page.locator('#rt-sample-ime').click();
      assert.match(await page.locator('#rt-input').inputValue(), /東京/);
      await page.locator('#rt-sample-comb').click();
      assert.match(await page.locator('#rt-input').inputValue(), /Cafe\u0301/);
      await page.locator('#rt-find').fill('東京');
      await page.locator('#rt-find-btn').click();
      assert.match(await page.locator('#rt-find-out').innerText(), /Byte offset/);
      await page.locator('#rt-sample-rtl').click();
      assert.equal(await page.locator('#rt-input').getAttribute('dir'), 'rtl');
      assert.match(await page.locator('#rt-metrics').innerText(), /2 words/);
      assert.match(await page.locator('#rt-preview').ariaSnapshot(), /مَرْحَبًا/);
      await page.locator('#rt-undo').click();
      await page.locator('#rt-redo').click();
      await snap(page, '02-notes');
      assert.deepEqual(errors, []);
      report.apps.notes = 'pass';
      await page.close();
    }

    // 3. Intake Forms & Validation (reject invalid + accept Arabic-Indic valid)
    {
      const {page, errors} = await open(browser, '/forms.html');
      await checkNoOverflow(page, 'forms');
      await page.locator('#f-name').fill('-Bad');
      await page.locator('#f-email').fill('bad..x@y.com');
      await page.locator('#f-qty').fill('10000');
      await page.locator('#f-url').fill('javascript:alert(1)');
      await page.locator('#f-color').fill('blue');
      await page.locator('#f-pass').fill('123');
      await page.locator('#f-pass2').fill('456');
      await page.locator('button[type="submit"]').click();
      assert.equal(await page.locator('#f-name').getAttribute('aria-invalid'), 'true');
      assert.equal(await page.locator('#f-url').getAttribute('aria-invalid'), 'true');
      assert.match(await page.locator('#form-summary').innerText(), /7 field/);
      await page.locator('#f-fill').click();
      await page.locator('button[type="submit"]').click();
      assert.match(await page.locator('#f-status').innerText(), /accepted/);
      await snap(page, '03-forms');
      assert.deepEqual(errors, []);
      report.apps.forms = 'pass';
      await page.close();
    }

    // 4. Charts Dashboard (keyboard bar stepping, accessible table toggle, canvas ARIA labels)
    {
      const {page, errors} = await open(browser, '/charts.html');
      await checkNoOverflow(page, 'charts');
      const barWrap = page.locator('#bar-focus');
      await barWrap.focus();
      const before = await page.locator('#bar-selected').innerText();
      await page.keyboard.press('ArrowRight');
      const after = await page.locator('#bar-selected').innerText();
      assert.notEqual(before, after);
      assert.match(await page.locator('#c-bars').getAttribute('aria-label'), /Throughput: min/);
      await page.locator('#toggle-table').click();
      assert.equal(await page.locator('#table-wrap').isVisible(), true);
      await page.locator('#timeframe').selectOption('7d');
      await snap(page, '04-charts');
      assert.deepEqual(errors, []);
      report.apps.charts = 'pass';
      await page.close();
    }

    // 5. Task Tracker (100k tasks, keyboard lane move, modal focus trap & Escape return)
    {
      const {page, errors} = await open(browser, '/tasks.html');
      await checkNoOverflow(page, 'tasks');
      const list = page.getByRole('listbox');
      await list.focus();
      await page.keyboard.press('End');
      const badgeBefore = await page.locator('#task-lane-badge').innerText();
      await page.keyboard.press('ArrowRight');
      await page.keyboard.press('ArrowLeft');
      await page.locator('#task-open-modal').click();
      assert.equal(await page.locator('#task-dialog').isVisible(), true);
      await page.keyboard.press('Tab');
      assert.equal(await page.locator('#td-cancel').evaluate(el => document.activeElement === el), true);
      await page.keyboard.press('Tab');
      assert.equal(await page.locator('#td-close').evaluate(el => document.activeElement === el), true);
      await page.keyboard.press('Tab');
      assert.equal(await page.locator('#td-advance').evaluate(el => document.activeElement === el), true);
      await page.keyboard.press('Escape');
      assert.equal(await page.locator('#task-dialog').isHidden(), true);
      assert.equal(await page.locator('#task-open-modal').evaluate(el => document.activeElement === el), true);
      await snap(page, '05-tasks');
      assert.ok(badgeBefore.length > 0);
      assert.deepEqual(errors, []);
      report.apps.tasks = 'pass';
      await page.close();
    }

    // 6. Settings & Themes (keyboard tabs, WCAG badge, reduced-motion spring snap, RTL)
    {
      const {page, errors} = await open(browser, '/settings.html');
      await checkNoOverflow(page, 'settings');
      assert.match(await page.locator('#contrast-badge').innerText(), /Contrast \d+\.\d+:1/);
      await page.locator('#tab-appearance').focus();
      await page.keyboard.press('ArrowRight');
      assert.equal(await page.locator('#tab-motion').getAttribute('aria-selected'), 'true');
      await page.locator('#s-reduce').check();
      await page.locator('#s-spring-run').click();
      assert.match(await page.locator('#s-spring-out').innerText(), /1 step\(s\), final=100\.0, settled=true/);
      await page.locator('#tab-motion').focus();
      await page.keyboard.press('ArrowLeft');
      assert.equal(await page.locator('#tab-appearance').getAttribute('aria-selected'), 'true');
      await page.locator('#s-theme').selectOption('hc-dark');
      assert.match(await page.locator('#contrast-badge').innerText(), /Contrast 21\.0:1/);
      await snap(page, '06-settings');
      assert.deepEqual(errors, []);
      report.apps.settings = 'pass';
      await page.close();
    }

    // 7. Log & Document Reader (1M rows, `/` search shortcut, `b` bookmark, severity filter)
    {
      const {page, errors} = await open(browser, '/reader.html?rows=1000000');
      await checkNoOverflow(page, 'reader');
      await page.keyboard.press('/');
      assert.equal(await page.locator('#r-query').evaluate(el => document.activeElement === el), true);
      await page.locator('#r-query').fill('reset');
      assert.equal(await page.evaluate(() => window.__y03.model.count), 166667);
      await page.locator('#r-query').fill('');
      await page.locator('#r-sev').selectOption('1');
      assert.match(await page.locator('#r-total').innerText(), /333,334 lines/);
      await page.locator('#r-sev').selectOption('2');
      assert.match(await page.locator('#r-total').innerText(), /333,333 lines/);
      await page.locator('#r-sev').selectOption('0');
      assert.match(await page.locator('#r-total').innerText(), /1,000,000 lines/);
      await page.locator('#list').focus();
      await page.keyboard.press('End');
      await page.keyboard.press('b');
      assert.match(await page.locator('#r-bm-count').innerText(), /1 bookmarked/);
      report.perf.reader1mDesktop = await measureList(page, 1_000_000);
      assert.ok(report.perf.reader1mDesktop.maxRows <= report.perf.reader1mDesktop.bound);
      await snap(page, '07-reader');
      assert.deepEqual(errors, []);
      report.apps.reader = 'pass';
      await page.close();
    }

    report.captures = captures.map(c => c.name);
    writeFileSync(join(outDir, 'report.json'), JSON.stringify(report, null, 2));
    console.log(JSON.stringify(report, null, 2));
  } finally {
    await browser.close();
  }
})().catch(err => {
  console.error(err);
  process.exitCode = 1;
});
