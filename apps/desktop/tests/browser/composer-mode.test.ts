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

async function openHarnessPage() {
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
  await page.goto(origin);
  await page.getByLabel("Prompt").waitFor();
  return { page, errors };
}

test("dismissing freshly generated item never resurrects it, and cancelling or unmounting aborts generation cleanly", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    // Bug #24: Generate item -> persisted in history -> Dismiss -> must remain gone.
    await page.getByLabel("Prompt").fill("sunlit studio");
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.getByRole("button", { name: "Remove from history" }).waitFor();
    assert.equal(await page.locator(".cm-tile").count(), 1);
    await page.getByRole("button", { name: "Remove from history" }).click();
    assert.equal(await page.locator(".cm-tile").count(), 0);

    // Bug #25: Deferred generation exposes Cancel generation button, aborts signal, and removes tile without error.
    await page.evaluate(() => (window as any).__composerTest.setDeferredGenerate(true));
    await page.getByLabel("Prompt").fill("deferred shot");
    await page.getByRole("button", { name: /Generate image/ }).click();
    const cancelBtn = page.getByRole("button", { name: "Cancel generation" });
    await cancelBtn.waitFor();
    await cancelBtn.click();
    assert.equal(await page.locator(".cm-tile").count(), 0);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.generateAborts()))[1], true);

    // Unmounting aborts in-flight generation too.
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.getByRole("button", { name: "Cancel generation" }).waitFor();
    await page.evaluate(() => (window as any).__composerTest.setMounted(false));
    await page.locator(".cm-container").waitFor({ state: "detached" });
    assert.equal((await page.evaluate(() => (window as any).__composerTest.generateAborts()))[2], true);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("ComposerModeView menu Home/End, IME Escape, hidden cleanup, history ref without tab yank, and dragLeave child transition work", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    // Bug #33: Rewrite model menu (>8 models) renders search textbox, preserves Home/End, ignores IME Escape, and closes when visible=false.
    await page.evaluate(() => (window as any).__composerTest.setExtraModels(8));
    await page.getByRole("button", { name: "Choose the rewrite model" }).click();
    const search = page.getByRole("textbox", { name: "Search models" });
    await search.waitFor();
    await search.fill("DeepSeek");
    await page.keyboard.press("Home");
    await page.keyboard.press("End");
    assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Search models");
    await page.evaluate(() => {
      const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true });
      Object.defineProperty(event, "keyCode", { value: 229 });
      Object.defineProperty(event, "isComposing", { value: true });
      document.dispatchEvent(event);
    });
    assert.equal(await page.locator(".cm-menu").count(), 1);
    await page.evaluate(() => (window as any).__composerTest.setVisible(false));
    await page.locator(".cm-menu").waitFor({ state: "detached" });
    await page.evaluate(() => (window as any).__composerTest.setVisible(true));

    // Bug #33: Adding a 3rd history reference on Video tab stays on Video tab, shows tooManyReferences notice, and rejects non-image history items.
    const pngDataUrl = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    await page.evaluate((url) => {
      (window as any).__composerTest.setHistory([
        { id: "h_bad", kind: "image", prompt: "bad", aspectRatio: "1:1", status: "ready", url: "data:text/plain;base64,aGVsbG8=", createdAt: 2 },
        { id: "h1", kind: "image", prompt: "ref", aspectRatio: "1:1", status: "ready", url, createdAt: 1 },
      ]);
    }, pngDataUrl);
    await page.getByRole("tab", { name: "Video" }).click();
    await page.locator('input[type="file"]').setInputFiles([
      { name: "r1.png", mimeType: "image/png", buffer: TINY_PNG },
      { name: "r2.png", mimeType: "image/png", buffer: TINY_PNG },
    ]);
    await page.getByRole("button", { name: "Use as reference" }).nth(1).click();
    assert.equal(await page.getByRole("tab", { name: "Video" }).getAttribute("aria-selected"), "true");
    await page.getByText("Up to 2 reference images.").waitFor();
    await page.getByRole("button", { name: "Use as reference" }).nth(0).click();
    await page.getByText("Use PNG or JPEG images.").waitFor();

    // Bug #33: dragLeave onto a child inside .cm-references keeps data-dragging set when room is available.
    await page.getByRole("button", { name: "Remove reference 1" }).click();
    await page.evaluate(() => {
      const section = document.querySelector(".cm-references") as HTMLElement;
      const dt = new DataTransfer();
      dt.items.add(new File(["x"], "drop.png", { type: "image/png" }));
      section.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt }));
    });
    await page.locator('.cm-references[data-dragging="true"]').waitFor();
    const afterChildLeave = await page.evaluate(async () => {
      const section = document.querySelector(".cm-references") as HTMLElement;
      const child = section.firstElementChild as HTMLElement;
      section.dispatchEvent(new DragEvent("dragleave", { bubbles: true, cancelable: true, relatedTarget: child }));
      await new Promise((r) => setTimeout(r, 50));
      return section.getAttribute("data-dragging");
    });
    assert.equal(afterChildLeave, "true");
    await page.evaluate(() => {
      const section = document.querySelector(".cm-references") as HTMLElement;
      section.dispatchEvent(new DragEvent("dragleave", { bubbles: true, cancelable: true, relatedTarget: document.body }));
    });
    await page.locator('.cm-references:not([data-dragging])').waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});
