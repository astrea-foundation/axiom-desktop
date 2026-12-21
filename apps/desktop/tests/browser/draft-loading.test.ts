import assert from "node:assert/strict";
import { after, before, test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type Page } from "playwright";
import { createServer, type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import type { DraftProbe } from "./draft-loading.fixture";

declare global { interface Window { draftProbe: DraftProbe } }
let browser: Browser, server: ViteDevServer;
before(async () => {
  server = await createServer({
    cacheDir: fileURLToPath(new URL("../../node_modules/.vite-tests/draft-loading", import.meta.url)),
    configFile: false, root: fileURLToPath(new URL("../../", import.meta.url)),
    plugins: [react()], server: { host: "127.0.0.1", port: 0 }, logLevel: "error",
  });
  await server.listen();
  browser = await chromium.launch();
});
after(async () => { await browser?.close(); await server?.close(); });

async function open(t: TestContext, mode: string) {
  const page = await browser.newPage();
  const errors: string[] = [];
  page.on("pageerror", error => errors.push(error.message));
  t.after(async () => { await page.close(); assert.deepEqual(errors, []); });
  page.setDefaultTimeout(6_000);
  const root = server.resolvedUrls!.local[0]!;
  await page.route("**/*", route => route.request().url().startsWith(root) ? route.continue() : route.abort());
  await page.goto(root + "tests/browser/draft-loading.fixture.html?mode=" + mode);
  await page.waitForFunction(adopting => adopting ? window.draftProbe?.ready : window.draftProbe?.blocked, mode === "adoption");
  return page;
}
const field = (page: Page) => page.locator("textarea[data-chat-input]");
const ready = (page: Page) => page.waitForFunction(() => window.draftProbe.ready);
const paste = (page: Page, name: string) => field(page).evaluate((input, name) => {
  const clipboardData = new DataTransfer();
  clipboardData.items.add(new File(["1"], name, { type: "text/plain" }));
  input.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
}, name);

test("typing before unlock preserves the saved prefix across close, remount and deliberate clear", async t => {
  const page = await open(t, "text");
  await field(page).pressSequentially("NEW");
  const close = page.evaluate(() => window.draftProbe.flush());
  await page.evaluate(() => window.draftProbe.release());
  await close;
  const saved = await page.evaluate(() => window.draftProbe.stored());
  assert.equal(saved.text, "EARLIERNEW");
  await page.evaluate(() => window.draftProbe.remount());
  await ready(page);
  assert.equal(await field(page).inputValue(), "EARLIERNEW");
  await field(page).fill("");
  await page.evaluate(() => window.draftProbe.flush());
  assert.equal(await page.evaluate(() => window.draftProbe.stored().text), "");
});

test("files pasted before unlock follow the earlier attachment, including after reopen", async t => {
  const page = await open(t, "files");
  await paste(page, "first.txt");
  await paste(page, "second.txt");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  await page.evaluate(() => window.draftProbe.flush());
  const expected = ["saved.txt", "first.txt", "second.txt"];
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), expected);
  await page.evaluate(() => window.draftProbe.remount());
  await ready(page);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), expected);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.errors), []);
});

test("a failed initial read blocks replacement and close until the same owner's retry", async t => {
  const page = await open(t, "text");
  await field(page).fill("NEW");
  await page.evaluate(() => { window.draftProbe.fail = true; window.draftProbe.release(); });
  await page.waitForFunction(() => window.draftProbe.errors.length > 0);
  await assert.rejects(page.evaluate(() => window.draftProbe.flush()));
  assert.equal(await page.evaluate(() => window.draftProbe.writes), 0);
  assert.equal(await field(page).inputValue(), "NEW");
  assert.equal(await page.evaluate(() => window.draftProbe.stored().text), "EARLIER");
  await page.evaluate(() => { window.draftProbe.fail = false; return window.draftProbe.flush(); });
  await ready(page);
  assert.equal(await page.evaluate(() => window.draftProbe.stored().text), "EARLIERNEW");
});

test("debounce cannot replace unread text or send another owner's edits to it", async t => {
  const page = await open(t, "text");
  await field(page).fill("NEW");
  // Cross the actual 250 ms debounce, without releasing the native read.
  await page.waitForTimeout(320);
  await page.evaluate(() => window.draftProbe.change("bob", null));
  await page.waitForFunction(() => document.querySelector("textarea")?.value === "OTHER");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  assert.equal(await field(page).inputValue(), "OTHER");
  assert.equal(await page.evaluate(() => window.draftProbe.writes), 0);
  await page.evaluate(() => window.draftProbe.change("alice", null));
  await ready(page);
  await page.evaluate(() => window.draftProbe.flush());
  const saved = await page.evaluate(() => window.draftProbe.stored());
  assert.deepEqual([saved.text, saved.other], ["EARLIERNEW", "OTHER"]);
});

test("switching threads before the first read saves each draft in its own thread", async t => {
  const page = await open(t, "text");
  await field(page).fill("NEW");
  await page.evaluate(() => window.draftProbe.change("alice", "second"));
  await page.waitForFunction(() => document.querySelector("textarea")?.value === "");
  await field(page).fill("SECOND");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  await page.evaluate(() => window.draftProbe.flush());
  assert.equal(await field(page).inputValue(), "SECOND");
  await page.evaluate(() => window.draftProbe.change("alice", null));
  await ready(page);
  assert.equal(await field(page).inputValue(), "EARLIERNEW");
});

test("failed attachment reads never create an empty replacement, and the next paste retries", async t => {
  const page = await open(t, "files");
  await paste(page, "rejected.txt");
  await page.evaluate(() => { window.draftProbe.fail = true; window.draftProbe.release(); });
  await page.waitForFunction(() => window.draftProbe.errors.length > 0);
  assert.equal(await page.evaluate(() => window.draftProbe.writes), 0);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["saved.txt"]);
  await page.evaluate(() => { window.draftProbe.fail = false; });
  await paste(page, "retry.txt");
  await ready(page);
  await page.evaluate(() => window.draftProbe.flush());
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["saved.txt", "retry.txt"]);
});

test("the saved files count toward the limit before accepting an early paste", async t => {
  const page = await open(t, "limit");
  await paste(page, "extra.txt");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  assert.match(await page.evaluate(() => window.draftProbe.errors.join(" ")), /at most 10/);
  assert.equal(await page.evaluate(() => window.draftProbe.writes), 0);
  assert.equal(await page.evaluate(() => window.draftProbe.stored().files.length), 10);
});

test("close waits for a paste accepted while the first read is still blocked", async t => {
  const page = await open(t, "files");
  await paste(page, "queued.txt");
  const close = page.evaluate(() => window.draftProbe.flush());
  await page.evaluate(() => window.draftProbe.release());
  await close;
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["saved.txt", "queued.txt"]);
});

test("close rejects a failed read instead of acknowledging a queued paste as saved", async t => {
  const page = await open(t, "files");
  await paste(page, "queued.txt");
  const close = assert.rejects(page.evaluate(() => window.draftProbe.flush()));
  await page.evaluate(() => { window.draftProbe.fail = true; window.draftProbe.release(); });
  await close;
  assert.equal(await page.evaluate(() => window.draftProbe.writes), 0);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["saved.txt"]);
});

test("a normal close inside the debounce commits the current edit before remount", async t => {
  const page = await open(t, "text");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  await field(page).press("End");
  await field(page).pressSequentially("NEW");
  await page.evaluate(async () => {
    await window.draftProbe.flush();
    window.draftProbe.remount();
  });
  await ready(page);
  assert.equal(await field(page).inputValue(), "EARLIERNEW");
});

for (const outcome of ["delayed", "failed", "lost acknowledgement"]) {
  test("signed-out text is hidden until the encrypted transfer is confirmed, " + outcome, async t => {
    const page = await open(t, "adoption");
    await field(page).fill("BEFORE");
    await page.evaluate(() => window.draftProbe.change("alice", null));
    await page.waitForFunction(() => window.draftProbe.blocked);
    assert.equal(await field(page).inputValue(), "");
    await field(page).fill("AFTER");
    assert.equal(await page.evaluate(() => window.draftProbe.ready), false);
    await page.evaluate(outcome => {
      window.draftProbe.fail = outcome === "failed";
      window.draftProbe.loseAck = outcome === "lost acknowledgement";
      window.draftProbe.release();
    }, outcome);
    if (outcome !== "delayed") {
      await page.waitForFunction(() => window.draftProbe.errors.length > 0);
      assert.equal(await field(page).inputValue(), "AFTER");
      assert.equal(await page.evaluate(() => window.draftProbe.ready), false);
      if (outcome === "failed") await assert.rejects(page.evaluate(() => window.draftProbe.flush()));
      await page.evaluate(() => { window.draftProbe.fail = false; window.draftProbe.loseAck = false; });
    }
    await page.evaluate(() => window.draftProbe.flush());
    await ready(page);
    assert.equal(await field(page).inputValue(), "BEFOREAFTER");
    assert.equal(await page.evaluate(() => window.draftProbe.stored().text), "BEFOREAFTER");
    await page.evaluate(() => window.draftProbe.change("second-account", null));
    await ready(page);
    assert.equal(await field(page).inputValue(), "");
  });
}

test("a switch during transfer never offers the signed-out text to another account", async t => {
  const page = await open(t, "adoption");
  await field(page).fill("CLAIMED BY ALICE");
  await page.evaluate(() => window.draftProbe.change("alice", null));
  await page.waitForFunction(() => window.draftProbe.blocked);
  await page.evaluate(() => window.draftProbe.change("second-account", null));
  await ready(page);
  assert.equal(await field(page).inputValue(), "");
  await page.evaluate(() => window.draftProbe.release());
  await page.waitForFunction(() => window.draftProbe.writes === 1);
  assert.equal(await field(page).inputValue(), "");
  await page.evaluate(() => window.draftProbe.change("alice", null));
  await ready(page);
  assert.equal(await field(page).inputValue(), "CLAIMED BY ALICE");
});

test("a paste after reconnect uses the current native attachment list", async t => {
  const page = await open(t, "files");
  await page.evaluate(() => window.draftProbe.release());
  await ready(page);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), ["saved.txt"]);
  await page.evaluate(() => window.draftProbe.reconnect());
  await ready(page);
  await paste(page, "pasted.txt");
  await page.evaluate(() => window.draftProbe.flush());
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["newer.txt", "pasted.txt"]);
});

test("a failed paste and a changed native draft are both retained on reconnect", async t => {
  const page = await open(t, "files");
  await page.evaluate(() => { window.draftProbe.release(); window.draftProbe.failWrite = true; });
  await ready(page);
  await paste(page, "unsaved.txt");
  await page.waitForFunction(() => window.draftProbe.errors.length > 0);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["saved.txt"]);
  await page.evaluate(() => { window.draftProbe.failWrite = false; window.draftProbe.reconnect(); });
  await ready(page);
  await page.evaluate(() => window.draftProbe.flush());
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), ["newer.txt", "unsaved.txt"]);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), ["newer.txt", "unsaved.txt"]);
});

test("conflicting drafts above the limit stay editable until the user chooses which files to keep", async t => {
  const page = await open(t, "reconnect-full");
  await page.evaluate(() => { window.draftProbe.release(); window.draftProbe.failWrite = true; });
  await ready(page);
  await paste(page, "unsaved.txt");
  await page.waitForFunction(() => window.draftProbe.errors.length > 0);
  await page.evaluate(() => { window.draftProbe.failWrite = false; window.draftProbe.reconnect(); });
  await page.waitForFunction(() => window.draftProbe.errors.length > 1);
  await assert.rejects(page.evaluate(() => window.draftProbe.flush()), /at most 10/);
  assert.equal(await page.evaluate(() => window.draftProbe.stored().files.length), 10);
  assert.equal(await page.evaluate(() => window.draftProbe.files.length), 11);
  await page.locator("[data-attachment-card] button").first().click();
  await page.evaluate(() => window.draftProbe.flush());
  const expected = [...Array.from({ length: 9 }, (_, i) => (i + 1) + ".txt"), "unsaved.txt"];
  assert.deepEqual(await page.evaluate(() => window.draftProbe.stored().files), expected);
  await page.evaluate(() => window.draftProbe.remount());
  await ready(page);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), expected);
});

test("close journals inactive-owner early text and failed attachments for the next launch", async t => {
  const page = await open(t, "text");
  await field(page).fill("SECOND");
  await page.evaluate(() => window.draftProbe.change("bob", null));
  await ready(page);
  await page.evaluate(() => window.draftProbe.release());
  await field(page).fill("BOB");
  await page.evaluate(() => window.draftProbe.flush());
  await page.evaluate(() => { window.draftProbe.remount(); window.draftProbe.change("alice", null); });
  await ready(page);
  assert.equal(await field(page).inputValue(), "EARLIERSECOND");
  await page.evaluate(() => { window.draftProbe.failWrite = true; });
  await paste(page, "alice.txt");
  await page.waitForFunction(() => window.draftProbe.errors.some(message => message.startsWith("Attachments")));
  await page.evaluate(() => window.draftProbe.change("bob", null));
  await ready(page);
  assert.equal(await field(page).inputValue(), "BOB");
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), []);
  await page.evaluate(() => { window.draftProbe.failWrite = false; return window.draftProbe.flush(); });
  await page.evaluate(() => { window.draftProbe.remount(); window.draftProbe.change("alice", null); });
  await ready(page);
  assert.deepEqual(await page.evaluate(() => window.draftProbe.files), ["saved.txt", "alice.txt"]);
  assert.equal(await field(page).inputValue(), "EARLIERSECOND");
});
