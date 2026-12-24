// Check the finished offline page on Chrome's actual WebGPU device.
// Install the existing Lens browser test dependencies first:
//   npm ci --prefix apps/lens/web
// Build Apex with web/build.sh, then run this file from the repository root.
import assert from "node:assert/strict";
import { createRequire } from "node:module";

const require = createRequire(new URL("../../lens/web/package.json", import.meta.url));
const { chromium } = require("playwright-core");
const browser = await chromium.launch({ channel: "chrome", headless: true, args: ["--enable-unsafe-webgpu"] });
try {
  const page = await browser.newPage({ offline: true, viewport: { width: 844, height: 390 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const instantiate = WebAssembly.instantiate;
    WebAssembly.instantiate = async (...args) => {
      const result = await instantiate(...args);
      const actual = result.instance.exports;
      window.slimeExports = actual;
      return { ...result, instance: { exports: {
        ...actual,
        start: (...startArgs) => {
          window.slimeState = startArgs[0];
          return actual.start(...startArgs);
        },
      } } };
    };
  });
  await page.goto(new URL("dist/index.html", import.meta.url).href);
  await page.waitForFunction(() => document.getElementById("wait").hidden);
  assert.deepEqual(errors, []);
  await page.evaluate(() => slimeExports.memory.grow(64));
  await page.waitForFunction(() => {
    const wait = document.getElementById("wait");
    const note = document.getElementById("note");
    const canvas = document.getElementById("view");
    return wait.hidden && note.hidden && canvas.width > 0 && canvas.height > 0
      && window.slimeState && slimeExports.probe(slimeState, 0) >= 100
      && slimeExports.probe(slimeState, 1) === 1;
  });
  assert.deepEqual(errors, []);
  const state = await page.evaluate(() => ({
    waitHidden: document.getElementById("wait").hidden,
    noteHidden: document.getElementById("note").hidden,
    canvas: [document.getElementById("view").width, document.getElementById("view").height],
    stage: slimeExports.probe(slimeState, 0),
    screen: slimeExports.probe(slimeState, 1),
  }));
  assert(state.waitHidden && state.noteHidden, JSON.stringify(state));
  console.log(JSON.stringify({ browser: browser.version(), ...state, errors }));
} finally {
  await browser.close();
}
