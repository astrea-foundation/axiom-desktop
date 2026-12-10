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
    assert.equal(downloads[0].download, "two-chibi-anime-whale-maid-girls.png");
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
