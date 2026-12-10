import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium, type Browser } from "playwright";
import { createServer, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const TINY_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);

let browser: Browser;
let server: ViteDevServer;
let origin: string;

before(async () => {
  server = await createServer({
    cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/composer-mode.test", import.meta.url)),
    configFile: false,
    root: fileURLToPath(new URL("../../src/renderer", import.meta.url)),
    plugins: [react(), tailwindcss()],
    server: { host: "127.0.0.1", port: 0 },
    logLevel: "error",
  });
  await server.listen();
  origin = server.resolvedUrls!.local[0]!;
  browser = await chromium.launch({ headless: true });
});

after(async () => {
  await browser?.close();
  await server?.close();
});

test("Enhance shows Enhancing only on the wand button and forwards attached reference images to a vision-capable model", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = route.request().url();
    if (url === origin) {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (url.startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(origin);
    await page.getByLabel("Prompt").waitFor();

    // Attach two reference images.
    await page.locator('input[type="file"]').setInputFiles([
      { name: "girl-one.png", mimeType: "image/png", buffer: TINY_PNG },
      { name: "girl-two.png", mimeType: "image/png", buffer: TINY_PNG },
    ]);
    await page.getByLabel("Prompt").fill("generate a picture of these two girls squabbling");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();

    // Enhancing… appears ONLY on the wand button, never duplicated under Generate image.
    const enhancingMatches = page.getByText("Enhancing…", { exact: true });
    await enhancingMatches.first().waitFor();
    assert.equal(await enhancingMatches.count(), 1, "Enhancing… should only appear on the wand button");
    assert.equal(await page.locator(".cm-generate-hint").count(), 0, "no duplicate hint beneath Generate image");
    assert.equal(
      await page.getByRole("button", { name: /Generate image/ }).getAttribute("aria-disabled"),
      "true",
      "Generate stays disabled while enhancing",
    );

    const rewrites = await page.evaluate(() => (window as any).__composerTest.rewrites());
    assert.equal(rewrites.length, 1);
    assert.equal(rewrites[0].modelId, "near:deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated", "prefers vision-capable model when references are attached");
    assert.equal(rewrites[0].referenceCount, 2);
    assert.deepEqual(rewrites[0].referenceNames, ["girl-one.png", "girl-two.png"]);
    assert.deepEqual(rewrites[0].referenceTypes, ["image/png", "image/png"]);

    await page.evaluate(() => (window as any).__composerTest.finishRewrite("Rewritten prompt using <image1> and <image2>."));
    assert.equal(await page.getByRole("textbox", { name: "Prompt", exact: true }).inputValue(), "Rewritten prompt using <image1> and <image2>.");
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Composer normalizes dropped PNG/JPEG files with missing MIME types and rejects unsupported files", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = route.request().url();
    if (url === origin) {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (url.startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(origin);
    await page.getByLabel("Prompt").waitFor();

    await page.evaluate((pngBase64) => {
      const bytes = Uint8Array.from(atob(pngBase64), (char) => char.charCodeAt(0));
      const dropzone = document.querySelector(".cm-dropzone")!;
      const data = new DataTransfer();
      data.items.add(new File([bytes], "dropped.JPG", { type: "" }));
      data.items.add(new File(["not an image"], "notes.txt", { type: "text/plain" }));
      dropzone.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: data }));
      dropzone.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: data }));
    }, TINY_PNG.toString("base64"));

    await page.getByRole("img", { name: "Reference 1" }).waitFor();
    await page.getByText("Use PNG or JPEG images.", { exact: true }).waitFor();

    await page.getByLabel("Prompt").fill("describe this reference");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    const rewrites = await page.evaluate(() => (window as any).__composerTest.rewrites());
    assert.equal(rewrites.length, 1);
    assert.deepEqual(rewrites[0].referenceNames, ["dropped.JPG"]);
    assert.deepEqual(rewrites[0].referenceTypes, ["image/jpeg"]);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});
