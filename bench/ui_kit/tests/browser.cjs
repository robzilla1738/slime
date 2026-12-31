// Run against the built static directory. Pass a URL and an artifact directory.
const assert = require('node:assert/strict');
const {chromium} = (() => { try { return require('playwright'); } catch { return require('playwright-core'); } })();
const {join} = require('node:path');

async function exercise(browser, rows, width, height) {
  const page = await browser.newPage({viewport:{width,height}, reducedMotion:'reduce'});
  const errors = [];
  page.setDefaultTimeout(4000);
  page.on('pageerror', e => errors.push(String(e)));
  await page.goto(process.argv[2] + '/?rows=' + rows);
  await page.waitForSelector('[data-ready]');
  const list = page.getByRole('listbox');
  const units = page.locator('#units');
  const query = page.getByRole('searchbox');
  const capture = name => page.screenshot({path: join(process.argv[3], name + width + '.png'),fullPage:true});
  await capture('inventory');
  await list.focus();
  await page.keyboard.press('End');
  const item = page.locator('[role=option][aria-selected=true]');
  assert.equal(await item.getAttribute('aria-posinset'),String(rows));
  assert.equal(await item.getAttribute('aria-setsize'),String(rows));
  assert.equal(await list.getAttribute('aria-activedescendant'),'row-' + rows);
  await page.keyboard.press('Enter');
  assert.equal(await units.evaluate(el => document.activeElement === el),true);
  const before = await units.inputValue();
  await units.fill('10000');
  await page.keyboard.press('Enter');
  assert.equal(await units.getAttribute('aria-invalid'),'true');
  await units.fill('777');
  await page.keyboard.press('Enter');
  assert.match(await item.innerText(),/777/);
  await query.fill('13');
  assert.equal(await query.evaluate(el => document.activeElement === el),true);
  assert.equal(await list.getByRole('option').count(),1);
  assert.equal(await units.inputValue(),'777');
  await page.locator('#undo').click();
  assert.equal(await units.inputValue(),before);
  await page.locator('#redo').click();
  assert.equal(await units.inputValue(),'777');
  await query.fill('4000001');
  assert.equal(await list.getByRole('option').count(),0);
  await page.locator('#uk-lang').selectOption('ar');
  await query.fill('١٣');
  assert.equal(await list.getByRole('option').count(),1);
  await list.focus();
  await page.keyboard.press('Home');
  assert.equal(await item.getAttribute('aria-posinset'),'1');
  assert.equal(await page.locator('html').getAttribute('dir'),'rtl');
  await page.locator('#uk-theme').selectOption('dark');
  await capture('rtl');
  await page.emulateMedia({forcedColors:'active'});
  assert.equal(await item.evaluate(el => getComputedStyle(el).outlineStyle),'solid');
  await capture('contrast');
  const tree = await list.ariaSnapshot();
  assert.match(tree,/option.*000013.*selected/);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),true);
  await query.fill('');
  await page.emulateMedia({forcedColors:'none'});
  const costs = await list.evaluate(async node => {
    const frames = [];
    let maxRows = 0;
    let prior = await new Promise(requestAnimationFrame);
    const height = node.querySelector('[role=option]').getBoundingClientRect().height;
    for (let n = 1; n <= 24; ++n) {
      node.scrollTop = n * (node.scrollHeight - node.clientHeight) / 24;
      const time = await new Promise(requestAnimationFrame);
      maxRows = Math.max(maxRows,node.querySelectorAll('[role=option]').length);
      frames.push(time - prior);
      prior = time;
    }
    frames.sort((a,b) => a-b);
    return {maxRows, bound:Math.ceil(node.clientHeight / height) + 1,
      medianMs:frames[12], p95Ms:frames[22], heapBytes:performance.memory?.usedJSHeapSize};
  });
  assert.ok(costs.maxRows <= costs.bound);
  assert.equal(await list.getByRole('option').last().getAttribute('aria-posinset'),String(rows));
  assert.deepEqual(errors,[]);
  console.log({rows,width,...costs});
  await page.close();
}

(async () => {
  const browser = await chromium.launch({channel:'chrome', headless:true});
  try {
    console.log(browser.version());
    await exercise(browser,100_000,390,844);
    await exercise(browser,1_000_000,1150,800);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
