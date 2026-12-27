const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "dispatch-web-"));
const server = spawn(
  process.execPath,
  [path.resolve(__dirname, "../run.mjs")],
  { env: { ...process.env, DISPATCH_DATA: tmp }, stdio: "inherit" },
);
(async () => {
  const browser = await chromium.launch({ channel: "chrome", headless: true });
  try {
    const page = await browser.newPage({ reducedMotion: "reduce" });
    page.setDefaultTimeout(4500);
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto("http://127.0.0.1:8790/");
    await page.getByText("Point #7", { exact: true }).waitFor();
    for (const width of [1100, 390, 320]) {
      await page.setViewportSize({ width, height: 1420 });
      await page.emulateMedia({
        colorScheme: width === 390 ? "dark" : "light",
      });
      await page.keyboard.press("Tab");
      assert(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
      await page.screenshot({
        path: path.join(tmp, width + ".png"),
        fullPage: false,
      });
    }
    await page.route(
      "**/reserve",
      async (route) => {
        const committed = await route.fetch();
        assert.equal(committed.status(), 201);
        await route.abort();
      },
      { times: 1 },
    );
    await page.locator("#reserve").click();
    await page.getByText("Retry same request").waitFor();
    await page.reload();
    await page.getByText("Retry same request").click();
    await page.getByText(/Confirmed #/).waitFor();
    await page.reload();
    await page.getByText("Point #11", { exact: true }).waitFor();
    await page.locator("#cancel").click();
    await page.getByText("Point #7", { exact: true }).waitFor();
    await page.locator("#dataset").selectOption("large");
    await page.getByText("100,003 locations").waitFor();
    await page.waitForFunction(() =>
      document.querySelector("#winner").textContent.startsWith("Point #"),
    );
    assert(await page.locator("#reserve").isDisabled());
    await page.context().setOffline(true);
    await page.goto(
      require("node:url").pathToFileURL(
        path.resolve(__dirname, "../../../target/dispatch/index.html"),
      ).href,
    );
    await page.getByText("100,003 locations").waitFor();
    await page.waitForFunction(() =>
      document.querySelector("#winner").textContent.startsWith("Point #"),
    );
    assert(await page.locator("#reserve").isDisabled());
    assert.deepEqual(errors, []);
    console.log("Dispatch web passed", tmp);
  } finally {
    await browser.close();
  }
})()
  .catch((e) => {
    console.error(e, tmp);
    process.exitCode = 1;
  })
  .finally(() => server.kill());
