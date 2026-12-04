import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { createServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

test("Make video offers qualified formats, submits the choice and preserves legacy requests", async () => {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const server = await createServer({ root, configFile: false, cacheDir: "node_modules/.vite-tests/video-aspect-ratios",
    plugins: [react(), tailwindcss()], server: { host: "127.0.0.1", port: 0 }, logLevel: "error" });
  await server.listen();
  try {
    const browser = await chromium.launch();
    try {
      const page = await browser.newPage();
      const origin = server.resolvedUrls!.local[0]!;
      const html = await server.transformIndexHtml("/test", '<html lang="en"><body><div id="root"></div><script type="module" src="/tests/browser/video-aspect-ratios.fixture.tsx"></script></body></html>');
      await page.route(`${origin}test*`, route => route.fulfill({ contentType: "text/html", body: html }));
      const id = `img_${"a".repeat(32)}`;
      for (const multiAspect of [true, false]) {
        await page.goto(`${origin}test${multiAspect ? "?v2" : ""}`);
        await page.getByRole("button", { name: "Make video", exact: true }).click();
        const ratio = page.getByRole("combobox", { name: "Aspect ratio" });
        if (multiAspect) {
          assert.equal(await ratio.inputValue(), "1:1");
          assert.deepEqual(await ratio.locator("option").evaluateAll(options => options.map(option => option.getAttribute("value"))),
            ["1:1", "16:9", "9:16"]);
          await ratio.selectOption("9:16");
        } else {
          assert.equal(await ratio.count(), 0);
        }
        await page.getByRole("textbox").fill("Slowly tilt the camera upward.");
        if (multiAspect && process.env.AXIOM_VIDEO_FORM_CAPTURE) {
          await page.locator("form").screenshot({ path: process.env.AXIOM_VIDEO_FORM_CAPTURE });
        }
        await page.getByRole("button", { name: /^Generate \(/ }).click();
        await page.locator("output").filter({ hasText: id }).waitFor();
        assert.deepEqual(JSON.parse(await page.locator("output").innerText()), {
          refs: [id], opening: id, ...(multiAspect ? { ratio: "9:16" } : {}),
        });
      }
    } finally {
      await browser.close();
    }
  } finally {
    await server.close();
  }
});
