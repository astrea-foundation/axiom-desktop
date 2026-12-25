import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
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

    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 1);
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

test("Composer normalizes dropped PNG/JPEG files with missing MIME types and rejects unsupported files", async () => {
  const { page, errors } = await openHarnessPage();
  try {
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
    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 1);
    const rewrites = await page.evaluate(() => (window as any).__composerTest.rewrites());
    assert.equal(rewrites.length, 1);
    assert.deepEqual(rewrites[0].referenceNames, ["dropped.JPG"]);
    assert.deepEqual(rewrites[0].referenceTypes, ["image/jpeg"]);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("History + image attaches onto Video tab without fetching blob URLs, and pasting images into Prompt adds references", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const base = new URL(origin);
    if (url.origin === base.origin && url.pathname === "/") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(`${origin}?history=1`);
    await page.getByRole("textbox", { name: "Prompt", exact: true }).waitFor();

    // Simulate strict connect-src 'self' CSP blocking fetch('blob:...').
    await page.evaluate(() => {
      const originalFetch = window.fetch.bind(window);
      window.fetch = (input, init) => {
        const url = typeof input === "string" ? input : input instanceof Request ? input.url : String(input);
        if (url.startsWith("blob:")) {
          return Promise.reject(new TypeError("Refused to connect to blob URL because it violates CSP"));
        }
        return originalFetch(input, init);
      };
    });

    // Switch to Video tab and click + Use as reference on the generated history image.
    await page.getByRole("tab", { name: "Video", exact: true }).click();
    await page.getByRole("button", { name: "Use as reference", exact: true }).click();
    await page.getByRole("img", { name: "Reference 1" }).waitFor();
    assert.equal(await page.getByText("Use PNG or JPEG images.").count(), 0);
    assert.deepEqual(await page.evaluate(() => (window as any).__composerTest.historyLoads()), ["hist-1"]);

    // Paste an image into the Prompt textarea via clipboardData.files and verify it attaches as Reference 2.
    await page.evaluate((pngBase64) => {
      const bytes = Uint8Array.from(atob(pngBase64), (char) => char.charCodeAt(0));
      const prompt = document.querySelector("textarea.cm-prompt-field") as HTMLTextAreaElement;
      prompt.focus();
      const data = new DataTransfer();
      data.items.add(new File([bytes], "", { type: "image/png" }));
      const event = new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data });
      prompt.dispatchEvent(event);
    }, TINY_PNG.toString("base64"));
    await page.getByRole("img", { name: "Reference 2" }).waitFor();

    // Switch to Image tab and paste via clipboardData.items fallback (empty .files) and verify Reference 1 attaches.
    await page.getByRole("tab", { name: "Image", exact: true }).click();
    const imagePaste = await page.evaluate((pngBase64) => {
      const bytes = Uint8Array.from(atob(pngBase64), (char) => char.charCodeAt(0));
      const prompt = document.querySelector("textarea.cm-prompt-field") as HTMLTextAreaElement;
      prompt.focus();
      const file = new File([bytes], "clipboard.png", { type: "image/png" });
      const data = {
        files: [] as unknown as FileList,
        items: [{ kind: "file", type: "image/png", getAsFile: () => file }],
      };
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", { value: data });
      prompt.dispatchEvent(event);
      return event.defaultPrevented;
    }, TINY_PNG.toString("base64"));
    assert.equal(imagePaste, true);
    await page.getByRole("img", { name: "Reference 1" }).waitFor();

    // Verify plain text paste in Prompt does NOT trigger file paste prevention.
    const textPastePrevented = await page.evaluate(() => {
      const prompt = document.querySelector("textarea.cm-prompt-field") as HTMLTextAreaElement;
      prompt.focus();
      const data = new DataTransfer();
      data.setData("text/plain", "hello world");
      const event = new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data });
      prompt.dispatchEvent(event);
      return event.defaultPrevented;
    });
    assert.equal(textPastePrevented, false);

    // Trigger Enhance to verify the pasted file received a valid filename and MIME type.
    await page.getByRole("textbox", { name: "Prompt", exact: true }).fill("animate these references");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 1);
    const rewrites = await page.evaluate(() => (window as any).__composerTest.rewrites());
    assert.equal(rewrites.length, 1);
    assert.deepEqual(rewrites[0].referenceNames, ["clipboard.png"]);
    assert.deepEqual(rewrites[0].referenceTypes, ["image/png"]);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Metadata loading cards render immediately without Generating text, hydrate lazily in view, paginate with Load more, and upgrade lightbox to full-res", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const base = new URL(origin);
    if (url.origin === base.origin && url.pathname === "/") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(`${origin}?paginated=1`);
    await page.getByText("Loading tile 1", { exact: true }).waitFor();

    // Header count reflects total persisted history immediately; empty state & "Generating…" must not appear.
    assert.equal(await page.locator(".cm-history-count").textContent(), "18");
    assert.equal(await page.getByText("Nothing here yet").count(), 0);
    assert.equal(await page.getByText("Generating…").count(), 0);
    assert.equal(await page.locator('.cm-tile[data-status="loading"]').count(), 16);
    // Load more stays visible and does NOT auto-fire while still scrolled at top of a full page.
    await page.getByRole("button", { name: "Load more", exact: true }).waitFor();

    // Loading tiles preserve Reuse prompt, Remove from history, and Use as reference actions immediately.
    await page.getByRole("button", { name: "Use as reference" }).first().click();
    await page.getByRole("img", { name: "Reference 1" }).waitFor();
    assert.deepEqual(await page.evaluate(() => (window as any).__composerTest.historyLoads()), ["hist-p1"]);

    // IntersectionObserver triggers onEnsureHistoryItem for tiles near viewport; resolve them into ready tiles.
    await page.waitForFunction(() => (window as any).__composerTest.ensuredIds().length > 0);
    const initiallyEnsured = await page.evaluate(() => (window as any).__composerTest.ensuredIds().length);
    await page.evaluate(() => (window as any).__composerTest.finishAllEnsures());
    await page.locator('.cm-tile[data-status="ready"] img').first().waitFor();
    assert.equal(await page.locator('.cm-tile[data-status="ready"]').count(), initiallyEnsured);

    // Clicking the tile opens the lightbox immediately and upgrades its src via onLoadHistoryReference.
    const thumbSrc = await page.locator('.cm-tile[data-status="ready"] img').first().getAttribute("src");
    assert.ok(thumbSrc);
    await page.evaluate(() => {
      const offered: string[] = (window as any).__offeredSaves = [];
      new MutationObserver(() => {
        const link = document.querySelector<HTMLAnchorElement>("dialog[open] a[download]");
        if (link) offered.push(link.href);
      }).observe(document.body, { subtree: true, childList: true, attributes: true });
    });
    await page.getByRole("button", { name: "Open image: Loading tile 1", exact: true }).click();
    const dialogImg = page.getByRole("dialog").locator("img");
    await dialogImg.waitFor();
    await page.waitForFunction(() => (window as any).__composerTest.historyLoads().length >= 2);
    await page.waitForFunction(
      (initialSrc) => {
        const img = document.querySelector("dialog[open] img") as HTMLImageElement | null;
        return Boolean(img && img.src && img.src !== initialSrc);
      },
      thumbSrc,
    );
    const save = page.getByRole("dialog").getByRole("link", { name: "Save image", exact: true });
    await save.waitFor();
    assert.equal(await save.getAttribute("href"), await dialogImg.getAttribute("src"));
    assert.match(await save.getAttribute("download") ?? "", /^loading-tile-1-.+\.png$/);
    assert.equal(await page.evaluate(src => (window as any).__offeredSaves.includes(src), thumbSrc), false, "a thumbnail is never offered as the image");
    const revokedBeforeClose = await page.evaluate(() => (window as any).__composerTest.revokedCount());
    await page.keyboard.press("Escape");
    await page.waitForFunction(
      (prev) => (window as any).__composerTest.revokedCount() > prev,
      revokedBeforeClose,
    );

    // Scrolling Load more into view triggers page 2 append, clears Load more button, and ensures new tiles.
    await page.evaluate(() => {
      const historyEl = document.querySelector(".cm-history");
      if (historyEl) historyEl.scrollTop = historyEl.scrollHeight;
    });
    await page.getByText("Page 2 tile 17", { exact: true }).waitFor();
    assert.equal(await page.locator(".cm-tile").count(), 18);
    await page.waitForFunction(() => new Set((window as any).__composerTest.ensuredIds()).size === 18);
    await page.evaluate(() => (window as any).__composerTest.finishAllEnsures());
    await page.waitForFunction(() => document.querySelectorAll('.cm-tile[data-status="ready"]').length === 18);
    assert.equal(await page.getByRole("button", { name: "Load more" }).count(), 0);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Tile buttons show hover tooltips, 3-dots menu supports full-res Download and Delete requires confirmation", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const base = new URL(origin);
    if (url.origin === base.origin && url.pathname === "/") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="dark"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(`${origin}?history=1`);
    const reuseBtn = page.getByRole("button", { name: "Reuse prompt", exact: true });
    const refBtn = page.getByRole("button", { name: "Use as reference", exact: true });
    const moreBtn = page.getByRole("button", { name: "More actions", exact: true });
    await reuseBtn.waitFor();

    // No direct × dismiss button anymore; no ugly native title attribute on tooltipped controls.
    assert.equal(await page.getByRole("button", { name: "Remove from history" }).count(), 0);
    assert.equal(await reuseBtn.getAttribute("title"), null);
    assert.equal(await refBtn.getAttribute("title"), null);

    // Hovering Reuse prompt renders a portalled tooltip above the button inside the viewport.
    await reuseBtn.hover();
    const reuseTip = page.getByRole("tooltip", { name: "Reuse prompt", exact: true });
    await reuseTip.waitFor();
    const tipBox = await reuseTip.boundingBox();
    assert.ok(tipBox && tipBox.width > 20 && tipBox.y >= 0);

    // Hovering Use as reference switches tooltip text cleanly.
    await refBtn.hover();
    await page.getByRole("tooltip", { name: "Use as reference", exact: true }).waitFor();

    // Moving away hides tooltips.
    await page.mouse.move(10, 10);
    await page.waitForFunction(() => document.querySelectorAll('[role="tooltip"]').length === 0);

    // Opening ⋮ reveals Download and Delete in a menu.
    await page.locator(".cm-tile").first().hover();
    await moreBtn.click();
    const menu = page.getByRole("menu", { name: "More actions" });
    await menu.waitFor();
    const downloadItem = page.getByRole("menuitem", { name: "Download" });
    const deleteItem = page.getByRole("menuitem", { name: "Delete" });
    await downloadItem.waitFor();
    await deleteItem.waitFor();

    // Record programmatic anchor clicks triggered by Download without leaving page.
    await page.evaluate(() => {
      (window as any).__downloadedAnchors = [];
      const origClick = HTMLAnchorElement.prototype.click;
      HTMLAnchorElement.prototype.click = function (this: HTMLAnchorElement) {
        if (this.hasAttribute("download")) {
          (window as any).__downloadedAnchors.push({ href: this.href, download: this.download });
          return;
        }
        return origClick.call(this);
      };
    });
    await downloadItem.click();
    await page.waitForFunction(() => (window as any).__downloadedAnchors.length === 1);
    const downloads = await page.evaluate(() => (window as any).__downloadedAnchors);
    assert.equal(downloads[0].download, "two-chibi-anime-whale-maid-girls-hist-1.png", "the ID keeps two images from one prompt apart");
    assert.ok(downloads[0].href.startsWith("blob:"));
    assert.deepEqual(await page.evaluate(() => (window as any).__composerTest.mediaLoads()), ["hist-1"]);

    // Clicking Delete opens confirmation modal without removing the tile yet.
    await page.locator(".cm-tile").first().hover();
    await moreBtn.click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
    const dialog = page.getByRole("alertdialog", { name: "Delete image?" });
    await dialog.waitFor();
    assert.equal(await page.locator(".cm-tile").count(), 1);

    // Cancel keeps the tile intact.
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    assert.equal(await page.locator("dialog[open]").count(), 0);
    assert.equal(await page.locator(".cm-tile").count(), 1);

    // Re-open -> Delete -> Confirm actually removes the tile.
    await page.locator(".cm-tile").first().hover();
    await moreBtn.click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
    const confirmDialog = page.getByRole("alertdialog", { name: "Delete image?" });
    await confirmDialog.waitFor();
    await confirmDialog.getByRole("button", { name: "Delete image", exact: true }).click();
    await page.waitForFunction(() => document.querySelectorAll(".cm-tile").length === 0);
    assert.equal(await page.locator("dialog[open]").count(), 0);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("dismissing freshly generated item never resurrects it, and cancelling or unmounting aborts generation cleanly", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    // Bug #24: Generate item -> persisted in history -> Delete -> must remain gone.
    await page.getByLabel("Prompt").fill("sunlit studio");
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.locator(".cm-tile").first().waitFor();
    assert.equal(await page.locator(".cm-tile").count(), 1);
    await page.locator(".cm-tile").first().hover();
    await page.getByRole("button", { name: "More actions", exact: true }).click();
    await page.getByRole("menuitem", { name: "Delete" }).click();
    const confirmDialog = page.getByRole("alertdialog", { name: "Delete image?" });
    await confirmDialog.waitFor();
    await confirmDialog.getByRole("button", { name: "Delete image", exact: true }).click();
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

test("Enhance failure surfaces actionable error detail, clears on model switch or edit, and tab changes report onKindChange", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const base = new URL(origin);
    if (url.origin === base.origin && url.pathname === "/") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="dark"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    await page.goto(origin);
    await page.getByLabel("Prompt").fill("a whale maid running");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.evaluate(() => (window as any).__composerTest.failRewrite(
      "Error invoking remote method 'agent:composer-rewrite': Error: The provider's security evidence failed verification. See verification diagnostics.",
    ));
    const alert = page.getByRole("alert");
    await alert.waitFor();
    const alertText = await alert.innerText();
    assert.match(alertText, /Couldn’t rewrite the prompt\. Your original is unchanged\./);
    assert.match(alertText, /The provider's security evidence failed verification\./);
    assert.doesNotMatch(alertText, /Error invoking remote method/);

    // Switching rewrite model clears stale rewrite error.
    await page.getByRole("button", { name: "Choose the rewrite model", exact: true }).click();
    await page.getByRole("menuitemradio", { name: /DeepSeek V4\.1 Flash/ }).click();
    assert.equal(await page.getByRole("alert").count(), 0);

    // Re-trigger error and confirm editing prompt also clears it.
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.evaluate(() => (window as any).__composerTest.failRewrite("Retry after temporary failure"));
    await page.getByRole("alert").waitFor();
    await page.getByLabel("Prompt").fill("a whale maid running faster");
    assert.equal(await page.getByRole("alert").count(), 0);

    // Tab changes invoke onKindChange cleanly.
    await page.getByRole("tab", { name: "Video" }).click();
    assert.equal(await page.evaluate(() => (window as any).__composerTest.kinds().at(-1)), "video");
    await page.getByRole("tab", { name: "Image" }).click();
    assert.equal(await page.evaluate(() => (window as any).__composerTest.kinds().at(-1)), "image");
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

test("free-tier limit errors in Composer mode show FreeLimitNotice without countdowns or failed cards and clear on post-upgrade generation", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    await page.getByLabel("Prompt").fill("A calm mountain cabin");
    await page.evaluate(() => (window as any).__composerTest.setNextGenerateError(
      "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue.",
    ));
    await page.getByRole("button", { name: /Generate image/ }).click();

    const imageBanner = page.locator('[data-announcement="limit"][data-free-limit="lifetime_image"]');
    await imageBanner.waitFor();
    const imageText = (await imageBanner.textContent()) ?? "";
    assert.match(imageText, /used all 10 free images/);
    for (const forbidden of [/per day/i, /24 hours/i, /Resets/i, /check back/i, /wait until/i]) {
      assert.doesNotMatch(imageText, forbidden);
    }
    assert.equal(await page.locator(".cm-tile").count(), 0, "unstarted limit rejection should not leave a failed history card");
    await imageBanner.getByRole("button", { name: "See plans" }).click();
    assert.equal(await page.evaluate(() => (window as any).__composerTest.plansOpenedCount()), 1);
    await imageBanner.getByRole("button", { name: "Dismiss" }).click();
    assert.equal(await imageBanner.count(), 0);

    // Video lifetime limit also surfaces without reset countdowns.
    await page.getByRole("tab", { name: "Video", exact: true }).click();
    await page.locator('input[type="file"]').setInputFiles([
      { name: "frame.png", mimeType: "image/png", buffer: TINY_PNG },
    ]);
    await page.getByRole("img", { name: "Reference 1" }).waitFor();
    await page.getByLabel("Prompt").fill("Gentle snow falling over the cabin");
    await page.evaluate(() => (window as any).__composerTest.setNextGenerateError(
      "Free plan limit reached: up to 4 videos per free account. Upgrade your plan to continue.",
    ));
    await page.getByRole("button", { name: /Generate video/ }).click();

    const videoBanner = page.locator('[data-announcement="limit"][data-free-limit="lifetime_video"]');
    await videoBanner.waitFor();
    const videoText = (await videoBanner.textContent()) ?? "";
    assert.match(videoText, /used all 4 free videos/);
    for (const forbidden of [/per day/i, /24 hours/i, /Resets/i, /check back/i, /wait until/i]) {
      assert.doesNotMatch(videoText, forbidden);
    }
    assert.equal(await page.locator(".cm-tile").count(), 0);
    await videoBanner.getByRole("button", { name: "Dismiss" }).click();
    assert.equal(await videoBanner.count(), 0);

    // Post-upgrade retry succeeds and creates a history tile with no limit notice.
    await page.getByRole("tab", { name: "Image", exact: true }).click();
    await page.getByLabel("Prompt").fill("Cabin after upgrade");
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.locator(".cm-tile").first().waitFor();
    assert.equal(await page.locator('[data-announcement="limit"]').count(), 0);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Delete all button hides when empty, confirms before clearing history, and shows busy state while preserving pending items", async () => {
  const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = new URL(route.request().url());
    const base = new URL(origin);
    if (url.origin === base.origin && url.pathname === "/") {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="dark"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (route.request().url().startsWith(origin)) return route.continue();
    return route.abort();
  });

  try {
    // Hidden when history is empty.
    await page.goto(origin);
    await page.getByLabel("Prompt").waitFor();
    assert.equal(await page.locator(".cm-history-clear").count(), 0);
    assert.equal(await page.getByRole("button", { name: "Delete all", exact: true }).count(), 0);

    // Visible when history is non-empty (?showcase=1 starts with 3 items).
    await page.goto(`${origin}?showcase=1`);
    await page.locator(".cm-tile").first().waitFor();
    assert.equal(await page.locator(".cm-tile").count(), 3);
    const deleteAllBtn = page.locator(".cm-history-clear");
    await deleteAllBtn.waitFor();
    assert.equal((await deleteAllBtn.textContent())?.trim(), "Delete all");

    // Clicking opens accessible alertdialog with item count and auto-focused Cancel button.
    await deleteAllBtn.click();
    const dialog = page.getByRole("alertdialog", { name: "Delete all history?" });
    await dialog.waitFor();
    const bodyText = await dialog.innerText();
    assert.match(bodyText, /3 items/);
    assert.match(bodyText, /images and videos/i);
    assert.match(bodyText, /permanently deleted/i);
    assert.equal(
      await page.evaluate(() => document.activeElement?.textContent?.trim()),
      "Cancel",
      "Cancel button should receive autoFocus",
    );

    // Cancel closes the dialog and preserves all items without invoking onClearHistory.
    await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
    assert.equal(await page.locator("dialog[open]").count(), 0);
    assert.equal(await page.locator(".cm-tile").count(), 3);
    assert.equal(await page.evaluate(() => (window as any).__composerTest.clearHistoryCalls()), 0);

    // Escape closes the dialog and preserves all items too.
    await deleteAllBtn.click();
    await dialog.waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await page.locator("dialog[open]").count(), 0);
    assert.equal(await page.locator(".cm-tile").count(), 3);
    assert.equal(await page.evaluate(() => (window as any).__composerTest.clearHistoryCalls()), 0);

    // Confirming invokes onClearHistory, empties the grid, and hides Delete all.
    await deleteAllBtn.click();
    await dialog.waitFor();
    await dialog.getByRole("button", { name: "Delete all", exact: true }).click();
    await page.waitForFunction(() => document.querySelectorAll(".cm-tile").length === 0);
    assert.equal(await page.locator("dialog[open]").count(), 0);
    assert.equal(await page.evaluate(() => (window as any).__composerTest.clearHistoryCalls()), 1);
    await page.getByText("Nothing here yet", { exact: true }).waitFor();
    assert.equal(await page.locator(".cm-history-clear").count(), 0);

    // Deferred async clear shows disabled busy state while in flight and preserves active pending items.
    const pngDataUrl = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    await page.evaluate((url) => {
      (window as any).__composerTest.setDeferredClear(true);
      (window as any).__composerTest.setHistory([
        { id: "pending-1", kind: "image", prompt: "In progress", aspectRatio: "1:1", status: "pending", createdAt: 3 },
        { id: "ready-1", kind: "image", prompt: "Finished shot", aspectRatio: "1:1", status: "ready", url, createdAt: 2 },
      ]);
    }, pngDataUrl);
    await deleteAllBtn.waitFor();
    await deleteAllBtn.click();
    await dialog.waitFor();
    assert.match(await dialog.innerText(), /1 item/);
    await dialog.getByRole("button", { name: "Delete all", exact: true }).click();

    await page.waitForFunction(() => {
      const btn = document.querySelector(".cm-history-clear") as HTMLButtonElement | null;
      return Boolean(btn && btn.disabled && btn.textContent?.includes("Deleting…"));
    });
    assert.equal(await page.evaluate(() => (window as any).__composerTest.clearHistoryCalls()), 2);

    await page.evaluate(() => (window as any).__composerTest.finishClear());
    await page.waitForFunction(() => document.querySelectorAll(".cm-history-clear").length === 0);
    assert.equal(await page.locator('.cm-tile[data-status="pending"]').count(), 1);
    assert.equal(await page.locator('.cm-tile[data-status="ready"]').count(), 0);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Fullscreen Composer video preserves aspect ratio with object-fit: contain instead of cropping (ASTAI-69)", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    await page.evaluate(() => {
      // Minimal valid MP4 header is unnecessary for CSS fullscreen styling checks; a ready video tile mounts <video>.
      (window as any).__composerTest.setHistory([
        {
          id: "vid-fullscreen-1",
          kind: "video",
          prompt: "Portrait clip in widescreen viewport",
          aspectRatio: "9:16",
          status: "ready",
          url: "data:video/mp4;base64,",
          createdAt: Date.now(),
        },
      ]);
    });

    const video = page.locator(".cm-tile-media video").first();
    await video.waitFor();

    // Inline tile keeps object-fit: cover.
    assert.equal(await video.evaluate((el) => getComputedStyle(el).objectFit), "cover");

    // Click the play overlay (provides user activation), then enter fullscreen on the <video>.
    await page.getByRole("button", { name: "Play video", exact: true }).click();
    const entered = await video.evaluate(async (el) => {
      await el.requestFullscreen();
      return {
        isFullscreen: document.fullscreenElement === el,
        objectFit: getComputedStyle(el).objectFit,
        backgroundColor: getComputedStyle(el).backgroundColor,
      };
    });
    assert.equal(entered.isFullscreen, true, "video should enter fullscreen");
    assert.equal(entered.objectFit, "contain", "fullscreen video must preserve aspect ratio instead of cropping");
    assert.equal(entered.backgroundColor, "rgb(0, 0, 0)", "fullscreen video should letterbox against black");

    // Exiting fullscreen restores inline object-fit: cover.
    const exited = await video.evaluate(async (el) => {
      await document.exitFullscreen();
      return {
        isFullscreen: document.fullscreenElement === el,
        objectFit: getComputedStyle(el).objectFit,
      };
    });
    assert.equal(exited.isFullscreen, false);
    assert.equal(exited.objectFit, "cover");
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("hiding ComposerModeView pauses playing videos, blocks hidden resume, and keeps them paused on return", async () => {
  const { page, errors } = await openHarnessPage();
  try {
    // Generate a real playable WebM clip in Chromium so <video>.play() / .pause() execute natively.
    const videoUrl = await page.evaluate(async () => {
      const canvas = document.createElement("canvas");
      canvas.width = 32;
      canvas.height = 32;
      const ctx = canvas.getContext("2d")!;
      let frame = 0;
      const draw = () => {
        ctx.fillStyle = frame++ % 2 === 0 ? "#2255aa" : "#aa5522";
        ctx.fillRect(0, 0, 32, 32);
      };
      draw();
      const timer = window.setInterval(draw, 40);
      const stream = canvas.captureStream(25);
      const chunks: Blob[] = [];
      const recorder = new MediaRecorder(stream, { mimeType: "video/webm" });
      recorder.ondataavailable = (event) => {
        if (event.data.size > 0) chunks.push(event.data);
      };
      const done = new Promise<string>((resolve) => {
        recorder.onstop = () => {
          window.clearInterval(timer);
          for (const track of stream.getTracks()) track.stop();
          resolve(URL.createObjectURL(new Blob(chunks, { type: "video/webm" })));
        };
      });
      recorder.start();
      await new Promise((resolve) => setTimeout(resolve, 350));
      recorder.stop();
      return done;
    });

    await page.evaluate((url) => {
      (window as any).__composerTest.setHistory([
        { id: "vid-playing", kind: "video", prompt: "Ocean waves", aspectRatio: "16:9", status: "ready", url, createdAt: 2 },
        { id: "vid-idle", kind: "video", prompt: "Quiet forest", aspectRatio: "16:9", status: "ready", url, createdAt: 1 },
      ]);
    }, videoUrl);

    const playButtons = page.getByRole("button", { name: "Play video" });
    await playButtons.first().waitFor();
    assert.equal(await playButtons.count(), 2);

    // Start only the first video; mute it so headless autoplay/playback policies never interfere.
    await page.evaluate(() => {
      const first = document.querySelectorAll("video")[0] as HTMLVideoElement;
      first.muted = true;
    });
    await playButtons.first().click();

    await page.waitForFunction(() => {
      const first = document.querySelectorAll("video")[0] as HTMLVideoElement | undefined;
      return Boolean(first && !first.paused && first.readyState >= 2);
    });

    // Track whether the idle video gets touched when hiding.
    const hiddenCheck = await page.evaluate(async () => {
      const [first, second] = Array.from(document.querySelectorAll("video")) as HTMLVideoElement[];
      let idlePauseCalls = 0;
      const origPause = second.pause.bind(second);
      second.pause = () => {
        idlePauseCalls += 1;
        return origPause();
      };
      (window as any).__composerTest.setVisible(false);
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const pausedAfterHide = first.paused;
      const timeAfterHide = first.currentTime;
      await new Promise((resolve) => setTimeout(resolve, 150));
      const timeStillStopped = first.currentTime;

      // Attempting to resume while hidden must be immediately paused again.
      await first.play().catch(() => undefined);
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const pausedAfterHiddenPlay = first.paused;

      return {
        pausedAfterHide,
        timeAfterHide,
        timeStillStopped,
        pausedAfterHiddenPlay,
        idlePauseCalls,
      };
    });

    assert.equal(hiddenCheck.pausedAfterHide, true, "playing video should pause when ComposerModeView hides");
    assert.equal(hiddenCheck.timeStillStopped, hiddenCheck.timeAfterHide, "video playback should not advance while hidden");
    assert.equal(hiddenCheck.pausedAfterHiddenPlay, true, "video must not stay playing if play is triggered while hidden");
    assert.equal(hiddenCheck.idlePauseCalls, 0, "already-paused videos should not have pause() invoked unnecessarily");

    // Returning to Composer Mode keeps the video paused until the user resumes it.
    await page.evaluate(() => (window as any).__composerTest.setVisible(true));
    await page.waitForTimeout(100);
    const afterReturn = await page.evaluate(async () => {
      const first = document.querySelectorAll("video")[0] as HTMLVideoElement;
      const pausedOnReturn = first.paused;
      await first.play();
      const playingAfterManualResume = !first.paused;
      first.pause();
      return { pausedOnReturn, playingAfterManualResume };
    });
    assert.equal(afterReturn.pausedOnReturn, true, "video must stay paused when returning to Composer Mode");
    assert.equal(afterReturn.playingAfterManualResume, true, "user should be able to resume playback after returning");
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Attached Composer reference survives source file deletion/mutation without NotReadableError on Rewrite and Generate (ASTAI-70)", async () => {
  const { page, errors } = await openHarnessPage();
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "axiom-composer-ref-"));
  const tempFile = path.join(tempDir, "ephemeral-ref.png");
  fs.writeFileSync(tempFile, TINY_PNG);

  try {
    // Attach a real disk-backed file via the file picker input.
    await page.locator('input[type="file"]').setInputFiles(tempFile);
    await page.getByRole("img", { name: "Reference 1" }).waitFor();

    // Delete the underlying file on disk to invalidate any lazy OS File handle (reproduces NotReadableError).
    fs.unlinkSync(tempFile);

    // Rewrite must still read the exact snapshotted bytes without NotReadableError.
    await page.getByLabel("Prompt").fill("turn this into a painted scene");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.getByText("Enhancing…", { exact: true }).waitFor();

    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 1);
    const rewrites = await page.evaluate(() => (window as any).__composerTest.rewrites());
    assert.equal(rewrites.length, 1);
    assert.deepEqual(rewrites[0].referenceNames, ["ephemeral-ref.png"]);
    assert.deepEqual(rewrites[0].referenceTypes, ["image/png"]);
    assert.deepEqual(rewrites[0].referenceByteLengths, [TINY_PNG.length]);

    await page.evaluate(() => (window as any).__composerTest.finishRewrite("A rich painted scene referencing <image1>."));
    assert.equal(await page.getByText(/Couldn’t rewrite the prompt/).count(), 0);

    // Generate must also read the snapshotted bytes cleanly after the source file is gone.
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.waitForFunction(() => (window as any).__composerTest.generateRefByteLengths().length === 1);
    assert.deepEqual(
      await page.evaluate(() => (window as any).__composerTest.generateRefByteLengths()),
      [[TINY_PNG.length]],
    );

    // Unreadable file at attach time is rejected immediately with a clear notice instead of breaking later.
    await page.evaluate(() => {
      const dropzone = document.querySelector(".cm-references")!;
      const broken = new File([new Uint8Array([1, 2, 3])], "revoked.png", { type: "image/png" });
      Object.defineProperty(broken, "arrayBuffer", {
        value: () => Promise.reject(new DOMException(
          "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
          "NotReadableError",
        )),
      });
      const event = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "dataTransfer", {
        value: { types: ["Files"], files: [broken] },
      });
      dropzone.dispatchEvent(event);
    });
    await page.getByText("Couldn’t read that image. Please select it again.", { exact: true }).waitFor();
    assert.equal(await page.getByRole("img", { name: "Reference 2" }).count(), 0);

    // Oversized (>20 MB) file is rejected at attach time without reading it into memory.
    await page.evaluate(() => {
      const dropzone = document.querySelector(".cm-references")!;
      const huge = new File([new Uint8Array([1])], "huge.png", { type: "image/png" });
      Object.defineProperty(huge, "size", { value: 25 * 1024 * 1024 });
      Object.defineProperty(huge, "arrayBuffer", {
        value: () => { throw new Error("should not read oversized file into memory"); },
      });
      const event = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "dataTransfer", {
        value: { types: ["Files"], files: [huge] },
      });
      dropzone.dispatchEvent(event);
    });
    await page.getByText("Reference images must be 20 MB or smaller.", { exact: true }).waitFor();
    assert.equal(await page.getByRole("img", { name: "Reference 2" }).count(), 0);

    assert.deepEqual(errors, []);
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
    await page.close();
  }
});

test("Composer Mode defaults to Auto (3:4), matches single/multi/EXIF reference orientations, and respects explicit overrides (ASTAI-40)", async () => {
  const { page, errors } = await openHarnessPage();
  const makePng = async (width: number, height: number): Promise<Buffer> => {
    const base64 = await page.evaluate(async ({ w, h }) => {
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d")!;
      ctx.fillStyle = "#c0392b";
      ctx.fillRect(0, 0, w, h);
      const blob = await new Promise<Blob>((resolve) => canvas.toBlob((b) => resolve(b!), "image/png"));
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let bin = "";
      for (const byte of bytes) bin += String.fromCharCode(byte);
      return btoa(bin);
    }, { w: width, h: height });
    return Buffer.from(base64, "base64");
  };
  const makeExifRotatedJpeg = async (rawWidth: number, rawHeight: number): Promise<Buffer> => {
    const base64 = await page.evaluate(async ({ w, h }) => {
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      const ctx = canvas.getContext("2d")!;
      ctx.fillStyle = "#2980b9";
      ctx.fillRect(0, 0, w, h);
      const blob = await new Promise<Blob>((resolve) => canvas.toBlob((b) => resolve(b!), "image/jpeg", 0.9));
      const bytes = new Uint8Array(await blob.arrayBuffer());
      let bin = "";
      for (const byte of bytes) bin += String.fromCharCode(byte);
      return btoa(bin);
    }, { w: rawWidth, h: rawHeight });
    const raw = Buffer.from(base64, "base64");
    assert.equal(raw[0], 0xff);
    assert.equal(raw[1], 0xd8);
    // APP1 EXIF segment declaring little-endian TIFF Orientation = 6 (90° CW -> displayed h x w).
    const exifSegment = Buffer.from([
      0xff, 0xe1, 0x00, 0x22,
      0x45, 0x78, 0x69, 0x66, 0x00, 0x00,
      0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00,
      0x01, 0x00,
      0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00,
      0x00, 0x00, 0x00, 0x00,
    ]);
    return Buffer.concat([raw.subarray(0, 2), exifSegment, raw.subarray(2)]);
  };

  try {
    const aspectBtn = page.locator("button.cm-field-button");
    // Default Image tab -> Auto (3:4) Portrait.
    assert.match(await aspectBtn.innerText(), /Auto \(3:4\)/);
    assert.match(await aspectBtn.innerText(), /Portrait/);

    // Zero-reference rewrite and generate must send concrete "3:4", never "auto".
    await page.getByLabel("Prompt").fill("zero ref portrait");
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 1);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.rewrites()))[0].aspectRatio, "3:4");
    await page.evaluate(() => (window as any).__composerTest.finishRewrite("zero ref portrait detailed"));
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.waitForFunction(() => (window as any).__composerTest.generates().length === 1);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.generates()))[0].aspectRatio, "3:4");

    // 16:9 PNG -> Auto (16:9) Landscape.
    const png16x9 = await makePng(32, 18);
    const png9x16 = await makePng(18, 32);
    await page.locator('input[type="file"]').setInputFiles([
      { name: "wide.png", mimeType: "image/png", buffer: png16x9 },
    ]);
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (16:9)"));
    assert.match(await aspectBtn.innerText(), /Landscape/);
    await page.getByRole("button", { name: "Enhance", exact: true }).click();
    await page.waitForFunction(() => (window as any).__composerTest.rewrites().length === 2);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.rewrites()))[1].aspectRatio, "16:9");
    await page.evaluate(() => (window as any).__composerTest.finishRewrite("wide prompt"));
    await page.getByRole("button", { name: /Generate image/ }).click();
    await page.waitForFunction(() => (window as any).__composerTest.generates().length === 2);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.generates()))[1].aspectRatio, "16:9");

    // Add 9:16 PNG alongside 16:9 PNG -> symmetric geometric average 1:1 Square.
    await page.locator('input[type="file"]').setInputFiles([
      { name: "tall.png", mimeType: "image/png", buffer: png9x16 },
    ]);
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (1:1)"));
    assert.match(await aspectBtn.innerText(), /Square/);

    // Remove tall ref -> back to Auto (16:9); remove wide ref -> back to Auto (3:4).
    await page.getByRole("button", { name: "Remove reference 2" }).click();
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (16:9)"));
    await page.getByRole("button", { name: "Remove reference 1" }).click();
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (3:4)"));

    // EXIF-rotated JPEG (raw 32x16, Orientation=6 -> displayed 16x32 = 1:2 portrait).
    const rotatedJpeg = await makeExifRotatedJpeg(32, 16);
    await page.locator('input[type="file"]').setInputFiles([
      { name: "rotated.jpg", mimeType: "image/jpeg", buffer: rotatedJpeg },
    ]);
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (1:2)"));
    assert.match(await aspectBtn.innerText(), /Portrait/);

    // Video tab defaults to Auto (3:4), clamps 21:9 ref to Auto (16:9), supports explicit override & returning to Auto.
    await page.getByRole("tab", { name: "Video" }).click();
    assert.match(await aspectBtn.innerText(), /Auto \(3:4\)/);
    const png21x9 = await makePng(42, 18);
    await page.locator('input[type="file"]').setInputFiles([
      { name: "ultrawide.png", mimeType: "image/png", buffer: png21x9 },
    ]);
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (16:9)"));
    await aspectBtn.click();
    const autoItem = page.getByRole("menuitemradio", { name: "Auto (16:9 Landscape)" });
    await autoItem.waitFor();
    assert.equal(await autoItem.getAttribute("aria-checked"), "true");
    await page.getByRole("menuitemradio", { name: "9:16 Portrait" }).click();
    assert.match(await aspectBtn.innerText(), /9:16/);
    assert.doesNotMatch(await aspectBtn.innerText(), /Auto/);
    await page.getByRole("textbox", { name: "Prompt", exact: true }).fill("video override");
    await page.getByRole("button", { name: /Generate video/ }).click();
    await page.waitForFunction(() => (window as any).__composerTest.generates().length === 3);
    assert.equal((await page.evaluate(() => (window as any).__composerTest.generates()))[2].aspectRatio, "9:16");
    await aspectBtn.click();
    await page.getByRole("menuitemradio", { name: "Auto (16:9 Landscape)" }).click();
    await page.waitForFunction(() => document.querySelector("button.cm-field-button")?.textContent?.includes("Auto (16:9)"));

    // Reusing a historical 4:3 image switches draft to explicit 4:3.
    await page.evaluate(() => {
      (window as any).__composerTest.setHistory([
        {
          id: "hist-43",
          kind: "image",
          prompt: "historical 4:3 shot",
          aspectRatio: "4:3",
          status: "ready",
          url: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
          createdAt: Date.now(),
        },
      ]);
    });
    await page.getByRole("listitem").filter({ hasText: "historical 4:3 shot" }).getByRole("button", { name: "Reuse prompt", exact: true }).click();
    await page.waitForFunction(() => {
      const text = document.querySelector("button.cm-field-button")?.textContent ?? "";
      return text.includes("4:3") && !text.includes("Auto");
    });

    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("Composer Mode defaults to Quality on paid accounts and stays on Fast with Quality locked on free tier (ASTAI-92)", async () => {
  const openWithQuery = async (query: string) => {
    const page = await browser.newPage({ viewport: { width: 1120, height: 800 }, bypassCSP: true });
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.setDefaultTimeout(8000);
    await page.addInitScript({ content: "window.__name = (fn) => fn;" });
    await page.route("**/*", (route) => {
      const url = route.request().url();
      if (url === `${origin}${query}`) {
        return route.fulfill({
          contentType: "text/html",
          body: `<!doctype html><html data-theme="light"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/composer-mode.tsx", import.meta.url))}");</script></body></html>`,
        });
      }
      if (url.startsWith(origin)) return route.continue();
      return route.abort();
    });
    await page.goto(`${origin}${query}`);
    await page.getByLabel("Prompt").waitFor();
    return { page, errors };
  };

  // Paid account with quality modes enabled starts on Quality ($0.022 for default Auto 3:4) and submits quality unless switched.
  const paid = await openWithQuery("/?qualityModes=1");
  try {
    const qualityGroup = paid.page.getByRole("group", { name: "Quality" });
    await qualityGroup.waitFor();
    assert.equal(await qualityGroup.getByRole("button", { name: "Quality" }).getAttribute("aria-pressed"), "true");
    assert.equal(await qualityGroup.getByRole("button", { name: "Fast" }).getAttribute("aria-pressed"), "false");
    const generateBtn = paid.page.getByRole("button", { name: /Generate image/ });
    assert.match(await generateBtn.textContent() ?? "", /\$0\.022/);

    await paid.page.getByLabel("Prompt").fill("High detail portrait");
    await generateBtn.click();
    await paid.page.waitForFunction(() => (window as any).__composerTest.generateQualities().length === 1);
    assert.deepEqual(await paid.page.evaluate(() => (window as any).__composerTest.generateQualities()), ["quality"]);

    // Switching explicitly to Fast updates price ($0.0071 for Auto 3:4) and submitted quality.
    await qualityGroup.getByRole("button", { name: "Fast" }).click();
    assert.equal(await qualityGroup.getByRole("button", { name: "Fast" }).getAttribute("aria-pressed"), "true");
    assert.match(await generateBtn.textContent() ?? "", /\$0\.0071/);
    await generateBtn.click();
    await paid.page.waitForFunction(() => (window as any).__composerTest.generateQualities().length === 2);
    assert.deepEqual(await paid.page.evaluate(() => (window as any).__composerTest.generateQualities()), ["quality", "fast"]);
    assert.deepEqual(paid.errors, []);
  } finally {
    await paid.page.close();
  }

  // Free-tier account stays on Fast ($0.0071 for Auto 3:4) with Quality locked.
  const free = await openWithQuery("/?qualityModes=1&freeTier=1");
  try {
    const qualityGroup = free.page.getByRole("group", { name: "Quality" });
    await qualityGroup.waitFor();
    assert.equal(await qualityGroup.getByRole("button", { name: "Fast" }).getAttribute("aria-pressed"), "true");
    const lockedQuality = qualityGroup.locator('button[data-locked="true"]');
    assert.equal(await lockedQuality.count(), 1);
    const generateBtn = free.page.getByRole("button", { name: /Generate image/ });
    assert.match(await generateBtn.textContent() ?? "", /\$0\.0071/);

    await free.page.getByLabel("Prompt").fill("Free tier sketch");
    await generateBtn.click();
    await free.page.waitForFunction(() => (window as any).__composerTest.generateQualities().length === 1);
    assert.deepEqual(await free.page.evaluate(() => (window as any).__composerTest.generateQualities()), ["fast"]);
    assert.deepEqual(free.errors, []);
  } finally {
    await free.page.close();
  }
});
