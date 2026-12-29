import assert from "node:assert/strict";
import { after, before, test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type Page } from "playwright";
import { createServer, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import type { DraftIsolationProbe } from "./draft-isolation.fixture";

declare global {
  interface Window {
    draftIsolationProbe: DraftIsolationProbe;
  }
}

let browser: Browser;
let server: ViteDevServer;

before(async () => {
  server = await createServer({
    cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/draft-isolation", import.meta.url)),
    configFile: false,
    root: fileURLToPath(new URL("../../", import.meta.url)),
    plugins: [react(), tailwindcss()],
    server: { host: "127.0.0.1", port: 0 },
    logLevel: "error",
  });
  await server.listen();
  browser = await chromium.launch();
  // Let Vite finish cold dependency optimization before the first timed test page.
  const warmup = await browser.newPage();
  const root = server.resolvedUrls!.local[0]!;
  await warmup.route("**/*", (route) => (route.request().url().startsWith(root) ? route.continue() : route.abort()));
  await warmup.goto(`${root}tests/browser/draft-isolation.fixture.html`);
  await warmup.waitForFunction(() => window.draftIsolationProbe?.ready);
  await warmup.close();
});

after(async () => {
  await browser?.close();
  await server?.close();
});

async function open(t: TestContext, options?: { viewport?: { width: number; height: number }; hasTouch?: boolean; isMobile?: boolean }): Promise<Page> {
  const page = await browser.newPage({
    viewport: options?.viewport ?? { width: 390, height: 844 },
    hasTouch: options?.hasTouch ?? false,
    isMobile: options?.isMobile ?? false,
  });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  t.after(async () => {
    await page.close();
    assert.deepEqual(errors, []);
  });
  page.setDefaultTimeout(8_000);
  const root = server.resolvedUrls!.local[0]!;
  await page.route("**/*", (route) => (route.request().url().startsWith(root) ? route.continue() : route.abort()));
  await page.goto(`${root}tests/browser/draft-isolation.fixture.html`);
  await page.waitForFunction(() => window.draftIsolationProbe?.ready);
  return page;
}

test("draftChannel isolates keystrokes from root, Sidebar, ChatView, and hidden ComposerModeView while syncing switches, starters, edit mode, and multiline sizing", async (t) => {
  const page = await open(t);
  const input = page.locator("textarea[data-chat-input]");
  await page.evaluate(() => window.draftIsolationProbe.resetCounts());

  // 1. Typing in ChatView must NOT re-render root, Sidebar, ChatView, or hidden ComposerModeView.
  await input.click();
  await input.pressSequentially("Hello mobile Chrome typing test");
  const afterTyping = await page.evaluate(() => ({
    renders: { ...window.draftIsolationProbe.renders },
    draft: window.draftIsolationProbe.drafts["thread-a"],
  }));
  assert.equal(afterTyping.draft, "Hello mobile Chrome typing test");
  assert.equal(afterTyping.renders.root ?? 0, 0);
  assert.equal(afterTyping.renders.sidebar ?? 0, 0);
  assert.equal(afterTyping.renders.usageIndicator ?? 0, 0);
  assert.equal(afterTyping.renders.composerMode ?? 0, 0);

  // 2. Multiline growth & Backspace shrink work via native CSS field-sizing: content without inline height thrashing.
  const singleHeight = await input.evaluate((el) => el.getBoundingClientRect().height);
  assert.ok(singleHeight >= 20 && singleHeight <= 40, `expected single-line height ~24px, got ${singleHeight}`);
  await input.press("Shift+Enter");
  await input.pressSequentially("Line two");
  await input.press("Shift+Enter");
  await input.pressSequentially("Line three");
  const multiHeight = await input.evaluate((el) => ({
    height: el.getBoundingClientRect().height,
    inlineHeight: (el as HTMLTextAreaElement).style.height,
    supportsFieldSizing: CSS.supports("field-sizing", "content"),
  }));
  assert.ok(multiHeight.height > singleHeight + 24, `expected multiline height ${multiHeight.height} > ${singleHeight + 24}`);
  if (multiHeight.supportsFieldSizing) {
    assert.equal(multiHeight.inlineHeight, "");
  }
  for (let i = 0; i < "\nLine two\nLine three".length; i++) {
    await input.press("Backspace");
  }
  const shrunkHeight = await input.evaluate((el) => el.getBoundingClientRect().height);
  assert.ok(shrunkHeight <= singleHeight + 2, `expected Backspace to shrink back to ${singleHeight}, got ${shrunkHeight}`);

  // 3. Thread switching syncs the target thread's draft and preserves the previous thread's draft.
  await page.evaluate(() => window.draftIsolationProbe.setThread("thread-b"));
  await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value === "Saved draft B");
  await page.evaluate(() => window.draftIsolationProbe.setThread("thread-a"));
  await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value.startsWith("Hello mobile Chrome typing test"));

  // 4. Edit mode switches cleanly to controlled revision text, and cancelling restores the thread's buffered draft.
  await page.locator('[aria-label="Edit message"]').first().click();
  await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value === "Hello there");
  await page.locator('[data-revision-banner="edit"] button', { hasText: "Cancel" }).click();
  await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value.startsWith("Hello mobile Chrome typing test"));

  // 5. Submit clears the composer via revision bump.
  await page.locator('[aria-label="Send"]').click();
  await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>("textarea[data-chat-input]")?.value === "");
  const submitted = await page.evaluate(() => window.draftIsolationProbe.submitted);
  assert.equal(submitted.length, 1);
  assert.ok(submitted[0]!.startsWith("Hello mobile Chrome typing test"));

  // 6. WelcomeView starter pills preserve buffered draft text typed without parent re-renders.
  await page.evaluate(() => window.draftIsolationProbe.setMode("welcome"));
  await page.waitForSelector('[data-starter="image"]');
  await page.evaluate(() => window.draftIsolationProbe.resetCounts());
  await input.click();
  await input.pressSequentially("a neon fox");
  const welcomeRenders = await page.evaluate(() => ({ ...window.draftIsolationProbe.renders }));
  assert.equal(welcomeRenders.root ?? 0, 0);
  assert.equal(welcomeRenders.sidebar ?? 0, 0);
  assert.equal(welcomeRenders.composerMode ?? 0, 0);
  await page.locator('[data-starter="image"]').click();
  assert.equal(await input.inputValue(), "a neon fox");
  const storedHome = await page.evaluate(() => window.draftIsolationProbe.drafts.home);
  assert.equal(storedHome, "Create an image of a neon fox");

  // 7. Production useComposerMode hook keeps hidden ComposerModeView at 0 renders during 6 separate parent updates after capabilities load (R3-M3).
  await page.evaluate(() => window.draftIsolationProbe.setComposerOpen(true));
  await page.waitForFunction(() => window.draftIsolationProbe.composerSupported === true);
  await page.evaluate(() => window.draftIsolationProbe.setComposerOpen(false));
  await page.waitForTimeout(30);
  await page.evaluate(() => window.draftIsolationProbe.resetCounts());
  for (let i = 0; i < 6; i++) {
    await page.evaluate(() => window.draftIsolationProbe.forceParentRender());
    await page.waitForTimeout(10);
  }
  const afterParentUpdates = await page.evaluate(() => ({ ...window.draftIsolationProbe.renders }));
  assert.ok((afterParentUpdates.root ?? 0) >= 6, `expected >= 6 root renders, got ${afterParentUpdates.root}`);
  assert.equal(afterParentUpdates.composerModeExec ?? 0, 0, `expected 0 hidden ComposerModeView executions after capabilities loaded, got ${afterParentUpdates.composerModeExec}`);
});

test("short touch viewport caps composer height at 30dvh even when CSS field-sizing: content is supported", async (t) => {
  const page = await open(t, { viewport: { width: 844, height: 390 }, hasTouch: true, isMobile: true });
  const input = page.locator("textarea[data-chat-input]");
  await input.click();
  await input.fill(Array.from({ length: 20 }, (_, i) => `Line ${i + 1}`).join("\n"));
  const metrics = await input.evaluate((el) => ({
    height: el.getBoundingClientRect().height,
    maxHeight: getComputedStyle(el).maxHeight,
    pointerCoarse: matchMedia("(pointer: coarse)").matches,
  }));
  assert.equal(metrics.pointerCoarse, true, "expected Playwright mobile context to match (pointer: coarse)");
  // 30dvh of 390px is 117px (must NOT be overridden to 240px by @supports (field-sizing: content)).
  assert.ok(metrics.height <= 125, `expected coarse-pointer height <= 125px (30dvh of 390px), got ${metrics.height}px (max-height: ${metrics.maxHeight})`);
});

test("non-native textarea sizing fallback shrinks when replacing multiline text with a longer single line (R2-L4)", async (t) => {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  t.after(async () => {
    await page.close();
    assert.deepEqual(errors, []);
  });
  page.setDefaultTimeout(8_000);
  // Disable CSS.supports('field-sizing', 'content') before module load to exercise the JS fallback path.
  await page.addInitScript(() => {
    const orig = CSS.supports.bind(CSS);
    CSS.supports = ((...args: unknown[]) => {
      if (args[0] === "field-sizing" || (typeof args[0] === "string" && args[0].includes("field-sizing"))) return false;
      return (orig as (...a: unknown[]) => boolean)(...args);
    }) as typeof CSS.supports;
  });
  const root = server.resolvedUrls!.local[0]!;
  await page.route("**/*", (route) => (route.request().url().startsWith(root) ? route.continue() : route.abort()));
  await page.goto(`${root}tests/browser/draft-isolation.fixture.html`);
  await page.waitForFunction(() => window.draftIsolationProbe?.ready);

  const input = page.locator("textarea[data-chat-input]");
  await input.click();
  await input.fill("x\nx\nx\nx");
  const tallHeight = await input.evaluate((el) => el.getBoundingClientRect().height);
  assert.ok(tallHeight >= 80, `expected 4-line height >= 80px, got ${tallHeight}`);
  // Replace 7-char 4-line draft with 8-char 1-line draft (length increased, line count decreased).
  await input.fill("abcdefgh");
  const shrunkHeight = await input.evaluate((el) => el.getBoundingClientRect().height);
  assert.ok(shrunkHeight <= 36, `expected fallback textarea to shrink to single line <= 36px, got ${shrunkHeight}`);
});
