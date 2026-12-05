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
