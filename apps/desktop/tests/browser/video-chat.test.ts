import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { createServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

test("videos are requested in chat and completed media keep their viewing and download controls", async () => {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const server = await createServer({ root, configFile: false, cacheDir: "node_modules/.vite-tests/video-chat",
    plugins: [react(), tailwindcss()], server: { host: "127.0.0.1", port: 0 }, logLevel: "error" });
  await server.listen();
  try {
    const browser = await chromium.launch();
    try {
      const page = await browser.newPage();
      const origin = server.resolvedUrls!.local[0]!;
      const html = await server.transformIndexHtml("/test", '<html lang="en"><body><div id="root"></div><script type="module" src="/tests/browser/video-chat.fixture.tsx"></script></body></html>');
      await page.route(`${origin}test`, route => route.fulfill({ contentType: "text/html", body: html }));
      await page.route("**/fixture.mp4", route => route.fulfill({ contentType: "video/mp4", body: "" }));
      await page.goto(`${origin}test`);
      await page.getByRole("button", { name: "View generated image" }).waitFor();
      await page.getByRole("button", { name: "Regenerate image" }).waitFor();
      await page.getByText("Generated video", { exact: true }).scrollIntoViewIfNeeded();
      await page.locator("video[controls]").waitFor();
      const download = page.getByRole("link", { name: "Save MP4" });
      assert.match(await download.getAttribute("download") ?? "", /\.mp4$/);
      assert.equal(await page.getByRole("button", { name: /make video|animate|try another seed/i }).count(), 0);

      // The request reads like the image tool's: prompt, shape and the pictures it names, never raw JSON.
      await page.getByRole("button", { name: "Generated video; show details", exact: true }).click();
      const details = page.locator("[data-video-request-details]");
      await details.waitFor();
      const text = await details.innerText();
      assert.match(text, /Prompt\s+A sunny green park\. <Picture 1> runs across the lawn toward <Picture 2> while birds sing\./);
      assert.match(text, /Aspect ratio\s+16:9/);
      assert.match(text, /Length\s+5\.2 sec/);
      assert.match(text, /Size\s+1024 × 576/);
      assert.equal(await page.getByText(/reference_image_ids|"input"|vid_clip/).count(), 0, "raw arguments and tool output stay hidden");
      assert.deepEqual(await details.locator("section", { hasText: "Prompt" }).locator("p > span").allInnerTexts(),
        ["<Picture 1>", "<Picture 2>"], "prompt tokens are marked like the card labels");
      const cards = details.locator("[data-reference-image]");
      assert.equal(await cards.count(), 2);
      assert.match(await cards.nth(0).innerText(), /^<Picture 1>\s+img_7{32}$/);
      assert.match(await cards.nth(1).innerText(), /<Picture 2>\s+img_4{32}/);
      await page.waitForFunction(() => [...document.querySelectorAll<HTMLImageElement>("[data-reference-image] img")]
        .filter(image => image.naturalWidth === 320).length === 2);
      assert.ok(await details.evaluate((element, clip) => Boolean(element.compareDocumentPosition(clip!) & Node.DOCUMENT_POSITION_FOLLOWING),
        // The clip itself unloads while offscreen, so locate its figure.
        await page.locator("figure").last().elementHandle()), "request details appear above the clip");

      await page.getByRole("button", { name: "Video queue · #2 in line · About 20 sec to start; show details", exact: true }).click();
      const waiting = details.nth(1);
      await waiting.waitFor();
      const waitingText = await waiting.innerText();
      assert.match(waitingText, /Prompt\s+Pan across <Picture 1>\.\s+Aspect ratio\s+1:1 \(default\)\s+Length\s+5 sec\s+Reference image\s+<Picture 1>/);
      assert.doesNotMatch(waitingText, /Size/, "size is known only once the clip exists");
      assert.doesNotMatch(`${text}\n${waitingText}`, /opening/i, "every reference is just a reference image");
      if (process.env.AXIOM_VIDEO_DETAILS_CAPTURE) {
        await details.first().scrollIntoViewIfNeeded();
        await page.screenshot({ path: process.env.AXIOM_VIDEO_DETAILS_CAPTURE, fullPage: true, animations: "disabled" });
      }
      const composer = page.getByRole("textbox");
      assert.equal(await composer.count(), 1);
      const prompt = "Make a 5-second vertical video from this image. Slowly tilt the camera up.";
      await composer.fill(prompt);
      await composer.press("Enter");
      await page.locator("output").getByText(prompt, { exact: true }).waitFor();
    } finally {
      await browser.close();
    }
  } finally {
    await server.close();
  }
});
