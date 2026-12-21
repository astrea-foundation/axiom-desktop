import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium, type Browser } from "playwright";
import { createServer, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

let browser: Browser;
let server: ViteDevServer;
let origin: string;

before(async () => {
  server = await createServer({
    cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/interaction-card.test", import.meta.url)),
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

async function open() {
  const page = await browser.newPage({ viewport: { width: 960, height: 720 }, bypassCSP: true });
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.addInitScript({ content: "window.__name = (fn) => fn;" });
  await page.route("**/*", (route) => {
    const url = route.request().url();
    if (url === origin) {
      return route.fulfill({
        contentType: "text/html",
        body: `<!doctype html><html data-theme="dark"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/interaction-card.tsx", import.meta.url))}");</script></body></html>`,
      });
    }
    if (url.startsWith(origin)) return route.continue();
    return route.abort();
  });
  await page.goto(origin);
  await page.waitForFunction(() => Boolean((window as any).__interactionTest));
  return { page, errors };
}

test("submits single-select, multi-select, and free-text answers from ACP requestedSchema", async () => {
  const { page, errors } = await open();
  try {
    await page.evaluate(() => {
      (window as any).__interactionTest.reset({
        id: "elicit-mixed",
        requestId: 1,
        sessionId: "sess-1",
        kind: "elicitation",
        payload: {
          mode: "form",
          sessionId: "sess-1",
          message: "AstreaAI needs 3 answer(s) to continue",
          requestedSchema: {
            type: "object",
            properties: {
              theme: { type: "string", title: "Choose a theme", enum: ["cherry", "plain"] },
              tags: {
                type: "array",
                title: "Pick tags",
                minItems: 1,
                maxItems: 2,
                items: { type: "string", enum: ["alpha", "beta", "gamma"] },
              },
              note: { type: "string", title: "Add a note", minLength: 1 },
            },
            required: ["theme", "tags", "note"],
          },
        },
      });
    });

    const continueButton = page.getByRole("button", { name: "Continue", exact: true });
    assert.equal(await continueButton.isDisabled(), true);

    await page.getByRole("radio", { name: "cherry", exact: true }).click();
    await page.getByRole("checkbox", { name: "alpha", exact: true }).click();
    await page.getByRole("checkbox", { name: "gamma", exact: true }).click();
    assert.equal(await page.getByRole("checkbox", { name: "beta", exact: true }).isDisabled(), true);
    assert.equal(await continueButton.isDisabled(), true);

    await page.getByLabel("Add a note").fill("keep it compact");
    assert.equal(await continueButton.isDisabled(), false);
    await continueButton.click();

    const calls = await page.evaluate(() => (window as any).__interactionTest.calls());
    assert.deepEqual(calls, [
      {
        id: "elicit-mixed",
        outcome: {
          action: "accept",
          content: {
            theme: "cherry",
            tags: ["alpha", "gamma"],
            note: "keep it compact",
          },
        },
      },
    ]);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});

test("plan_propose submits required decision without optional text fields and Decline rejects", async () => {
  const { page, errors } = await open();
  try {
    await page.evaluate(() => {
      (window as any).__interactionTest.reset({
        id: "elicit-plan",
        requestId: 2,
        sessionId: "sess-plan",
        kind: "elicitation",
        payload: {
          mode: "form",
          sessionId: "sess-plan",
          message: "AstreaAI needs 3 answer(s) to continue",
          requestedSchema: {
            type: "object",
            properties: {
              decision: {
                type: "string",
                title: "Review this plan",
                enum: ["approve", "request_revision", "abandon"],
              },
              line_range: { type: "string", title: "Revision line/range (N, N-M, or all)" },
              comment: { type: "string", title: "Revision comment" },
            },
            required: ["decision"],
          },
        },
      });
    });

    const continueButton = page.getByRole("button", { name: "Continue", exact: true });
    assert.equal(await continueButton.isDisabled(), true);
    await page.getByRole("radio", { name: "approve", exact: true }).click();
    assert.equal(await continueButton.isDisabled(), false);
    await continueButton.click();

    await page.getByRole("button", { name: "Decline", exact: true }).click();

    const calls = await page.evaluate(() => (window as any).__interactionTest.calls());
    assert.deepEqual(calls, [
      {
        id: "elicit-plan",
        outcome: { action: "accept", content: { decision: "approve" } },
      },
      {
        id: "elicit-plan",
        outcome: { action: "decline" },
      },
    ]);
    assert.deepEqual(errors, []);
  } finally {
    await page.close();
  }
});
