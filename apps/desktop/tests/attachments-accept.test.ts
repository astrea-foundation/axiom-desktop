import assert from "node:assert/strict";
import test from "node:test";
import { attachmentAccept, extractPastedFiles, imageAttachmentAccept } from "@axiom/chat-core/attachments";
import type { ProviderModel } from "@axiom/chat-core/types";

function model(overrides: Partial<ProviderModel> = {}): ProviderModel {
  return {
    id: "m1",
    model: "m1",
    label: "M1",
    shortLabel: "M1",
    providerId: "near",
    providerLabel: "NEAR",
    supportsImages: false,
    fileMimeTypes: [],
    tags: [],
    ...overrides,
  };
}

test("attachmentAccept includes both MIME types and file extensions so native file dialogs enable files and images", () => {
  assert.equal(attachmentAccept(undefined), ".unsupported");
  assert.equal(attachmentAccept(model()), ".unsupported");

  const docAccept = attachmentAccept(model({ fileMimeTypes: ["application/pdf", "text/plain"] })).split(",");
  assert.ok(docAccept.includes("application/pdf"));
  assert.ok(docAccept.includes(".pdf"));
  assert.ok(docAccept.includes("text/plain"));
  assert.ok(docAccept.includes(".txt"));
  assert.ok(docAccept.includes(".ts"));
  assert.ok(docAccept.includes(".rs"));

  const imgAccept = attachmentAccept(model({ supportsImages: true })).split(",");
  assert.ok(imgAccept.includes("image/png"));
  assert.ok(imgAccept.includes(".png"));
  assert.ok(imgAccept.includes(".jpg"));
  assert.ok(imgAccept.includes(".webp"));

  const welcomeImages = imageAttachmentAccept().split(",");
  assert.ok(welcomeImages.includes("image/png"));
  assert.ok(welcomeImages.includes(".png"));
  assert.ok(welcomeImages.includes(".jpeg"));
});

test("extractPastedFiles prefers clipboardData.files and falls back to clipboardData.items", () => {
  assert.deepEqual(extractPastedFiles(null), []);
  assert.deepEqual(extractPastedFiles(undefined), []);

  const fileA = new File(["a"], "a.png", { type: "image/png" });
  const fileB = new File(["b"], "b.png", { type: "image/png" });

  assert.deepEqual(
    extractPastedFiles({
      files: [fileA] as unknown as FileList,
      items: [{ kind: "file", getAsFile: () => fileB }] as unknown as DataTransferItemList,
    } as unknown as DataTransfer),
    [fileA],
  );

  assert.deepEqual(
    extractPastedFiles({
      files: [] as unknown as FileList,
      items: [
        { kind: "string", getAsFile: () => null },
        { kind: "file", getAsFile: () => fileB },
      ] as unknown as DataTransferItemList,
    } as unknown as DataTransfer),
    [fileB],
  );
});
