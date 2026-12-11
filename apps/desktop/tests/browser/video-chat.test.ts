import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { createServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { createDesktopChatHost } from "../../src/renderer/src/desktopHost";

test("Desktop ChatHost keeps media callbacks stable across window fullscreen toggles", () => {
  const windowed = createDesktopChatHost({ isMac: true, fullScreen: false, trafficLightInsetClass: "pl-[76px]" });
  const full = createDesktopChatHost({ isMac: true, fullScreen: true, trafficLightInsetClass: "pl-[76px]" });
  assert.equal(windowed.loadGeneratedVideo, full.loadGeneratedVideo);
  assert.equal(windowed.releaseGeneratedVideo, full.releaseGeneratedVideo);
  assert.equal(windowed.loadGeneratedImage, full.loadGeneratedImage);
  assert.equal(windowed.releaseGeneratedImage, full.releaseGeneratedImage);
  assert.equal(windowed.chrome?.fullScreen, false);
  assert.equal(full.chrome?.fullScreen, true);
});

test("generated video stays fullscreen across top-edge scroll, window chrome fullscreen toggle, and offscreen scroll", async () => {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const server = await createServer({ root, configFile: false, cacheDir: "node_modules/.vite-tests/video-fullscreen",
    plugins: [react(), tailwindcss()], server: { host: "127.0.0.1", port: 0 }, logLevel: "error" });
  await server.listen();
  try {
    const browser = await chromium.launch();
    try {
      const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
      const origin = server.resolvedUrls!.local[0]!;
      const html = await server.transformIndexHtml("/fs", '<html lang="en"><body><div id="root"></div><script type="module" src="/tests/browser/video-fullscreen.fixture.tsx"></script></body></html>');
      await page.route(`${origin}fs`, route => route.fulfill({ contentType: "text/html", body: html }));
      await page.route("**/fixture.mp4", route => route.fulfill({ contentType: "video/mp4", body: "" }));
      await page.goto(`${origin}fs`);

      // Scroll the video into view so it loads, then scroll its top >160px above the viewport
      // (past IntersectionObserver's rootMargin) while its bottom controls remain visible.
      await page.evaluate(() => document.querySelector("figure")!.scrollIntoView({ block: "center" }));
      await page.locator("video[controls]").waitFor();
      await page.evaluate(() => {
        const scroller = document.getElementById("scroller")!;
        const rect = document.querySelector("figure")!.getBoundingClientRect();
        scroller.scrollTop += rect.top + 200;
      });
      await page.waitForTimeout(150);

      const before = await page.evaluate(() => {
        const video = document.querySelector("video")!;
        const figure = document.querySelector("figure")!;
        (window as unknown as { __videoRef?: HTMLVideoElement }).__videoRef = video;
        video.addEventListener("click", () => { void video.requestFullscreen(); }, { once: true });
        return {
          figureHeight: Math.round(figure.getBoundingClientRect().height),
          stats: (window as unknown as { __videoFullscreenTest: { stats: () => { loads: number; releases: number } } }).__videoFullscreenTest.stats(),
        };
      });
      assert.ok(before.figureHeight > 400, `expected tall figure before fullscreen, got ${before.figureHeight}`);
      assert.equal(before.stats.loads, 1);
      assert.equal(before.stats.releases, 0);

      // Click in the visible upper-middle region of the video (above the native controls bar) via viewport coordinates.
      const box = await page.locator("video").boundingBox();
      assert.ok(box);
      const visibleTop = Math.max(0, box.y);
      const visibleBottom = Math.min(800, box.y + box.height);
      await page.mouse.click(box.x + box.width / 2, visibleTop + (visibleBottom - visibleTop) * 0.35);
      await page.waitForFunction(() => document.fullscreenElement === document.querySelector("video"), { timeout: 5000 });
      await page.waitForTimeout(200);

      // Figure must keep its reserved layout height instead of collapsing to ~18px.
      const duringFs = await page.evaluate(() => ({
        sameNode: (window as unknown as { __videoRef?: HTMLVideoElement }).__videoRef === document.querySelector("video"),
        isFullscreen: document.fullscreenElement === document.querySelector("video"),
        figureHeight: Math.round(document.querySelector("figure")!.getBoundingClientRect().height),
        stats: (window as unknown as { __videoFullscreenTest: { stats: () => { loads: number; releases: number } } }).__videoFullscreenTest.stats(),
      }));
      assert.equal(duringFs.sameNode, true, "video element must not unmount when entering fullscreen");
      assert.equal(duringFs.isFullscreen, true, "video must remain fullscreen when top is scrolled >160px offscreen");
      assert.equal(duringFs.figureHeight, before.figureHeight, "figure layout box must not collapse in fullscreen");
      assert.equal(duringFs.stats.loads, 1);
      assert.equal(duringFs.stats.releases, 0);

      // Simulate Desktop Electron's window:fullscreen-changed IPC flipping chrome.fullScreen -> true.
      await page.evaluate(() => {
        (window as unknown as { __videoFullscreenTest: { setWindowFullScreen: (v: boolean) => void } }).__videoFullscreenTest.setWindowFullScreen(true);
      });
      await page.waitForTimeout(200);
      const afterChromeToggle = await page.evaluate(() => ({
        sameNode: (window as unknown as { __videoRef?: HTMLVideoElement }).__videoRef === document.querySelector("video"),
        isFullscreen: document.fullscreenElement === document.querySelector("video"),
        stats: (window as unknown as { __videoFullscreenTest: { stats: () => { loads: number; releases: number; fullScreen: boolean } } }).__videoFullscreenTest.stats(),
      }));
      assert.equal(afterChromeToggle.stats.fullScreen, true);
      assert.equal(afterChromeToggle.sameNode, true, "video must not unmount when Desktop window enters fullscreen");
      assert.equal(afterChromeToggle.isFullscreen, true, "video must stay fullscreen when Desktop chrome updates");
      assert.equal(afterChromeToggle.stats.loads, 1);
      assert.equal(afterChromeToggle.stats.releases, 0);

      // Even scrolling the figure completely offscreen while fullscreen must not unload the active fullscreen video.
      await page.evaluate(() => { document.getElementById("scroller")!.scrollTop = 0; });
      await page.waitForTimeout(200);
      const whileOffscreenFs = await page.evaluate(() => ({
        sameNode: (window as unknown as { __videoRef?: HTMLVideoElement }).__videoRef === document.querySelector("video"),
        isFullscreen: document.fullscreenElement === document.querySelector("video"),
        stats: (window as unknown as { __videoFullscreenTest: { stats: () => { loads: number; releases: number } } }).__videoFullscreenTest.stats(),
      }));
      assert.equal(whileOffscreenFs.sameNode, true);
      assert.equal(whileOffscreenFs.isFullscreen, true);
      assert.equal(whileOffscreenFs.stats.releases, 0);

      // Once fullscreen exits while still offscreen, the video unloads cleanly and releases its handle.
      await page.evaluate(async () => {
        await document.exitFullscreen();
        (window as unknown as { __videoFullscreenTest: { setWindowFullScreen: (v: boolean) => void } }).__videoFullscreenTest.setWindowFullScreen(false);
      });
      await page.waitForFunction(() => document.querySelector("video") === null);
      const afterExitOffscreen = await page.evaluate(() =>
        (window as unknown as { __videoFullscreenTest: { stats: () => { loads: number; releases: number } } }).__videoFullscreenTest.stats(),
      );
      assert.equal(afterExitOffscreen.releases, 1);
    } finally {
      await browser.close();
    }
  } finally {
    await server.close();
  }
});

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
