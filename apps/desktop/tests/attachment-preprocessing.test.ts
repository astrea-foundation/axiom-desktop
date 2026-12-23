import assert from "node:assert/strict";
import test from "node:test";
import { readAttachment } from "../../../packages/chat-core/src/attachments";

test("generation attachments preserve source proportions before provider grid fitting", async () => {
  const originalBitmap = Object.getOwnPropertyDescriptor(globalThis, "createImageBitmap");
  const originalDocument = Object.getOwnPropertyDescriptor(globalThis, "document");
  const context = { imageSmoothingEnabled: false, imageSmoothingQuality: "low", drawImage() {} };
  let format: string | undefined;
  const canvas = { width: 0, height: 0, getContext: () => context,
    toBlob: (done: (blob: Blob) => void, mime: string) => { format = mime; done(new Blob(["png"], { type: mime })); } };
  Object.defineProperty(globalThis, "createImageBitmap", { configurable: true, value: async () => ({ width: 3000, height: 4000, close() {} }) });
  Object.defineProperty(globalThis, "document", { configurable: true, value: { createElement: () => canvas } });
  try {
    const image = await readAttachment(new File(["photo"], "photo.jpg", { type: "image/jpeg" }));
    assert.equal(image.kind, "image");
    assert.equal(format, "image/png");
    assert.equal(context.imageSmoothingQuality, "high");
    assert.ok(context.imageSmoothingEnabled);
    assert.equal(canvas.width * 4, canvas.height * 3);
    assert.ok(canvas.width * canvas.height > 1024 * 1024);
    assert.ok(canvas.width * canvas.height <= 2048 * 2048);
    await readAttachment(new File(["photo"], "photo.jpg", { type: "image/jpeg" }), { maxImagePixels: 1024 * 1024 });
    assert.ok(canvas.width * canvas.height <= 1024 * 1024);
    Object.defineProperty(globalThis, "createImageBitmap", { configurable: true, value: async () => ({ width: 288, height: 255, close() {} }) });
    await readAttachment(new File(["art"], "art.png", { type: "image/png" }));
    assert.deepEqual([canvas.width, canvas.height], [288, 255]);
    Object.defineProperty(globalThis, "createImageBitmap", { configurable: true, value: async () => ({ width: 500, height: 1, close() {} }) });
    await readAttachment(new File(["line"], "line.png", { type: "image/png" }));
    assert.deepEqual([canvas.width, canvas.height], [500, 32], "very thin uploads keep a usable size");
  } finally {
    if (originalBitmap) Object.defineProperty(globalThis, "createImageBitmap", originalBitmap);
    else Reflect.deleteProperty(globalThis, "createImageBitmap");
    if (originalDocument) Object.defineProperty(globalThis, "document", originalDocument);
    else Reflect.deleteProperty(globalThis, "document");
  }
});
