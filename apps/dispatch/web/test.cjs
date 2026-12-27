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
    await page.locator("#mode").selectOption("cpu");
    await page
      .locator("#timing")
      .filter({ hasText: /^CPU ·/ })
      .waitFor();
    const reference = await page.locator("#winner").textContent();
    await page.locator("#mode").selectOption("workers");
    await page
      .locator("#timing")
      .filter({ hasText: /^WORKERS ·/ })
      .waitFor();
    assert.equal(await page.locator("#winner").textContent(), reference);
    assert.match(await page.locator("#bytes").textContent(), /workers/);
    if (process.argv.includes("--incident")) {
      await page.getByText("Incorrect write", { exact: true }).waitFor();
      const operation = page.getByRole("combobox", {
        name: "Recorded request",
      });
      const shot = async (name, width, colorScheme) => {
        await page.setViewportSize({ width, height: 1300 });
        await page.emulateMedia({ colorScheme });
        assert(
          await page.evaluate(
            () => document.documentElement.scrollWidth <= innerWidth,
          ),
        );
        await page
          .locator("#incident")
          .screenshot({ path: path.join(tmp, name + ".png") });
      };
      const read = (id) => page.locator("#" + id).textContent();
      assert.equal(await read("actual"), "2");
      assert.equal(await read("expected"), "1");
      assert(await page.locator("#previous").isDisabled());
      await shot("incorrect", 1100, "light");
      await page.locator("#next").focus();
      await page.keyboard.press("Enter");
      assert.equal(await read("response"), "409");
      await page.keyboard.press("Space");
      assert.equal(await read("response"), "201");
      assert.equal(await read("receipt"), '{"id":1,"point":7,"version":1}');
      await page.locator("#next").click();
      assert.match(await read("step-note"), /hidden/);
      assert.equal(await read("capacity"), "1");
      await page.locator("#next").click();
      assert(await page.locator("#next").isDisabled());
      await shot("repeat", 390, "dark");
      await shot("compact", 320, "light");
      await page.locator("#previous").click();
      await operation.selectOption({ index: 0 });
      await page.getByText("Copy map", { exact: true }).click();
      assert.equal(await read("actual"), "1");
      assert.equal(await read("expected"), "1");
      await shot("snapshot", 550, "dark");
      await page.getByText("Over budget", { exact: true }).waitFor();
      await page.getByText("Fix write", { exact: true }).click();
      await page.getByText("Checks passed", { exact: true }).waitFor();
      await page.getByText("Response body", { exact: true }).click();
      await page.evaluate(() => (document.body.style.zoom = "200%"));
      await page.locator("#next").focus();
      await page.locator("#next").hover();
      await shot("zoom", 1100, "light");
      assert(await operation.evaluate((e) => e.clientWidth > 210));
      await page.evaluate(() => (document.body.style.zoom = ""));
      const href = await page.locator("#download").getAttribute("href");
      assert.deepEqual(
        Buffer.from(href.split(",")[1], "base64"),
        fs.readFileSync(
          path.resolve(__dirname, "../replay/incident.slimecase"),
        ),
      );
      await page
        .locator("#incident")
        .screenshot({ path: path.join(tmp, "replay.png") });
    }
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
